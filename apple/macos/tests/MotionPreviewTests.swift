import Foundation

@main
struct MotionPreviewTests {
    static var checks = 0
    static func check(_ value: @autoclosure () -> Bool, _ message: String) {
        guard value() else { fputs("FAIL: \(message)\n", stderr); exit(1) }
        checks += 1
    }
    static func main() throws {
        let close = [PreviewCoverCandidate(index:0,timestampUs:2_500_000,time:2.5,issue:nil),
                     PreviewCoverCandidate(index:1,timestampUs:2_500_001,time:2.500001,issue:nil),
                     PreviewCoverCandidate(index:2,timestampUs:9_000_000,time:9,issue:nil)]
        let grouped = CoverTimelineGroup.layout(original:2.5,candidates:close,duration:10,width:320)
        check(grouped.flatMap(\.markers).count == 4,"nearby cover choices remain available")
        check(grouped.allSatisfy { $0.x >= 30 && $0.x <= 290 },"cover controls stay inside the track at both edges")
        check(zip(grouped,grouped.dropFirst()).allSatisfy { $1.x - $0.x >= 64 },"cover groups never overlap")
        let unknown = CoverTimelineGroup.layout(original:nil,candidates:[PreviewCoverCandidate(index:0,timestampUs:0,time:nil,issue:"unavailable")],duration:3,width:180)
        check(unknown.flatMap(\.markers).allSatisfy { $0.time == nil },"unknown cover times are never fabricated")
        check(unknown.flatMap(\.markers).first(where:{ $0.index == 0 })?.issue == "unavailable","unavailable candidate keeps its reason")
        check(CoverTimelineGroup.layout(original:0,candidates:close,duration:0,width:320).isEmpty,"unloaded duration has no fabricated timeline markers")
        let points = [ManualFramePoint(frame_index:0,presented_us:0,media_us:2_000_000),
                      ManualFramePoint(frame_index:1,presented_us:40_000,media_us:2_040_000),
                      ManualFramePoint(frame_index:2,presented_us:200_000,media_us:2_200_000)]
        check(ManualFrameTimeline.nearest(0,frames:points)==0,"manual first-frame zero remains valid")
        check(ManualFrameTimeline.nearest(0.19,frames:points)==2,"manual VFR seek uses actual presentation PTS rather than average fps")
        check(ManualFrameTimeline.nearest(.nan,frames:points)==0,"nonfinite seek does not invent a position")
        let hint = ManualSourceHint(frame_index:1,presented_us:40_000,verified:false,sources:[])
        let dense = ManualHintGroup.layout([hint,ManualSourceHint(frame_index:2,presented_us:41_000,verified:false,sources:[])],end:0.2,width:180)
        check(dense.count==1 && dense[0].hints.count==2,"nearby source hints combine into a reachable menu")
        check(ManualHintGroup.layout([hint],end:0.02,width:180).isEmpty,"out-of-range hints are not selectable markers")
        check(ManualHintGroup.layout([hint],end:.nan,width:180).isEmpty,"unknown or nonfinite timeline has no fabricated hints")
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("motion-preview-tests-" + UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false)
        defer { try? FileManager.default.removeItem(at: root) }
        var regularSource: URL?
        for (name, options) in [("regular", [:] as [String: Any]), ("offset", ["start_us": 2_000_000]), ("vfr", ["variable": true]), ("fractional", ["fractional": true])] {
            let directory = root.appendingPathComponent(name)
            var request = options; request["folder"] = directory.path
            let fixtureInfo = try fixture(request)
            let stamp = (fixtureInfo["cover_us"] as! Int64)
            let still = Array(try Data(contentsOf: directory.appendingPathComponent("still.jpg")))
            let video = Array(try Data(contentsOf: directory.appendingPathComponent("clip.mp4")))
            let bytes = try fixtureMotion(still: still, video: video, options: AndroidOptions(), time: Int(stamp), frame: 12)
            let source = directory.appendingPathComponent("motion.jpg")
            try Data(bytes).write(to: source)
            let session = try MotionPreviewSession.prepare(source: source, direction: "to-apple", token: StopToken())
            let times = fixtureInfo["frame_times_us"] as! [Int64]
            let expected = Double(times[12] - times[0]) / 1e6
            check(abs((session.coverTime ?? -100) - expected) < 0.00001, name + " cover uses presentation timeline")
            let raw = name == "offset" ? "2000:0" : "40:200"
            let tail = raw.padding(toLength:20,withPad:" ",startingAt:0) + ("LIVE_" + String(video.count)).padding(toLength:20,withPad:" ",startingAt:0)
            let legacy = directory.appendingPathComponent("legacy-hints.jpg")
            try Data(still + video + Array(tail.utf8)).write(to:legacy)
            let cue = try RustCore.engine(["mode":"manual-cover-frames","input":legacy.path,"output":directory.appendingPathComponent("hint-preview.mp4").path])
            let hints=cue["source_hints"] as! [[String:Any]]
            check(!hints.isEmpty,name + " maps actual source hints without guessing a midpoint")
            for hint in hints {
                let frame=(hint["frame_index"] as! NSNumber).intValue
                let us=(hint["presented_us"] as! NSNumber).doubleValue
                check(abs(us-Double(times[frame]))<=2,name + " hint matches original presentation PTS including leading empty edits")
                check(hint["verified"] as? Bool == false,name + " unknown legacy fields stay explicitly unconfirmed")
            }
            check(session.frameTimes.count == 30, name + " retains every visible frame")
            check(abs(session.frameTimes[0]) < 0.00001, name + " preview starts at zero")
            let first = try session.frame(at: -1), last = try session.frame(at: 1)
            check(first.time < last.time && last.time < session.duration, name + " hover endpoints decode real frames")
            check(first.image.width > 0 && last.image.height > 0, name + " decoded images exist")
            let firstData = first.image.dataProvider!.data! as Data, lastData = last.image.dataProvider!.data! as Data
            check(firstData != lastData, name + " hovering changes the actual image")
            let unchanged = try Data(contentsOf: source)
            check(unchanged == Data(bytes), name + " original remains untouched")
            check(MotionPreviewSession.frameIndex(fraction: .nan, duration: session.duration, times: session.frameTimes) == 0, name + " nonfinite pointer is bounded")
            if name == "regular" {
                regularSource = source
                for (label, timestamp) in [("missing", -1), ("outside", 99_000_000)] {
                    let candidate = directory.appendingPathComponent(label + ".jpg")
                    try Data(fixtureMotion(still: still, video: video, options: AndroidOptions(), time: timestamp, frame: 12)).write(to: candidate)
                    let unknown = try MotionPreviewSession.prepare(source: candidate, direction: "to-apple", token: StopToken())
                    check(unknown.coverTime == nil && unknown.coverIssue != nil, label + " cover is never fabricated")
                    let unknownFrame = try unknown.frame(at: 0.5)
                    check(unknownFrame.image.width > 0, label + " still allows video preview")
                }
                let output = root.appendingPathComponent("live")
                let result = try NativeBatch.run(sources: [source], output: output, options: ConversionOptions(), token: StopToken()) { _ in }
                check(result.counts["converted"] == 1, "conversion retains shared cover mapping")
                let pair = output.appendingPathComponent("motion.jpg.livephoto/motion.jpg")
                let apple = try MotionPreviewSession.prepare(source: pair, direction: "to-android", token: StopToken())
                check(abs((apple.coverTime ?? -100) - expected) < 0.00001, "reverse paired Live Photo cover")
                let appleFrame = try apple.frame(at: 0.8)
                check(appleFrame.image.width > 0, "reverse hover decodes paired video")
            }
        }
        let cancelled = StopToken(); cancelled.cancel()
        do {
            _ = try MotionPreviewSession.prepare(source: regularSource!, direction: "to-apple", token: cancelled)
            check(false, "cancelled preview must stop")
        } catch { check(true, "cancelled preview stopped") }
        let before = try cacheFolders()
        var session: MotionPreviewSession? = try MotionPreviewSession.prepare(source: regularSource!, direction: "to-apple", token: StopToken())
        check(session?.duration != nil, "owned preview cache created")
        let created = try cacheFolders().subtracting(before)
        check(created.count == 1, "one private cache per motion-photo session")
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(created.first!)
        let copies = try FileManager.default.contentsOfDirectory(atPath:folder.path).filter { $0.hasSuffix(".mp4") }
        check(copies == ["source.mp4"], "timeline owns just one embedded video")
        try Data([1, 2, 3]).write(to:regularSource!, options:.atomic)
        do {
            _ = try session!.frame(at:0)
            check(false, "a changed original invalidates a previously prepared preview")
        } catch {
            check(true, "changed original invalidated the preview")
        }
        session = nil
        let remaining = try cacheFolders().intersection(created)
        check(remaining.isEmpty, "preview cache cleaned when session released")
        print("PASS \(checks) motion preview checks")
    }

    static func cacheFolders() throws -> Set<String> {
        Set(try FileManager.default.contentsOfDirectory(atPath: FileManager.default.temporaryDirectory.path).filter { $0.hasPrefix("MomentStays-preview-") })
    }
}
