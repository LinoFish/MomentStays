import Foundation
import Testing
@testable import MomentStays

/// The whole iOS path with the linked core: stage, scan once, plan, convert one at a time,
/// and read each result from the outcome the conversion call answered.
struct NativeIntegrationTests {
    @Test @MainActor func roundTripThroughTheCorePlan() async throws {
        let root = try TestMedia.folder()
        defer { try? FileManager.default.removeItem(at: root) }
        let source = root.appendingPathComponent("motion.jpg"), still = root.appendingPathComponent("still.jpg")
        try TestMedia.motion().write(to: source)
        try TestMedia.still().write(to: still)
        let engine = NativeConversionAdapter()
        let work = BatchWork(inputs: [BatchInput(name: "motion.jpg", source: .folderFile(source)),
                                      BatchInput(name: "still.jpg", source: .folderFile(still))], engine: engine)
        await work.start(brand: "Google")
        defer { work.discard() }
        guard case .converted(let apple) = work.rows[0].state else { Issue.record("\(work.rows[0].state)"); return }
        #expect(apple.files.map(\.lastPathComponent) == ["motion.jpg", "motion.mov"])
        #expect(apple.image != nil)
        if case .skipped = work.rows[1].state {} else { Issue.record("Still photo should be skipped: \(work.rows[1].state)") }

        let back = BatchWork(inputs: [BatchInput(name: "LivePhoto", source: .livePair(apple.files[0], apple.files[1]))], engine: engine)
        await back.start(brand: "Samsung")
        defer { back.discard() }
        guard case .converted(let android) = back.rows[0].state else { Issue.record("\(back.rows[0].state)"); return }
        #expect(android.files.map(\.lastPathComponent) == ["motion.MP.jpg"])
        let reinspection: InspectionResult = try await withCheckedThrowingContinuation { c in
            engine.inspect(input: android.files[0], cancellation: InspectionCancellation()) { c.resume(with: $0) }
        }
        #expect(reinspection.classification == .motion)
    }
}
