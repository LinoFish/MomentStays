import Foundation
import UIKit

// Conversion-facing models shared by the app and its tests. The UI owns presentation only;
// the conversion implementation (`ConversionEngine`) is injected at the app boundary, and every
// batch goes through `BatchWork` (decisions by the core: `CoreBatchPlan`).
struct UnavailableEngine: ConversionEngine {
    func inspect(input: URL, cancellation: InspectionCancellation, completion: @escaping (Result<InspectionResult, ConversionError>) -> Void) {
        completion(.failure(ConversionError(code: .unavailable, message: String(localized: "Conversion is not available in this build."))))
    }
    func convert(request: ConversionRequest, progress: @escaping (ConversionProgress) -> Void, completion: @escaping (Result<ConversionResult, ConversionError>) -> Void) {
        completion(.failure(ConversionError(code: .unavailable, message: String(localized: "Conversion is not available in this build."))))
    }
}
enum ConversionFailure: LocalizedError {
    case unavailable, unreadable
    var errorDescription: String? {
        switch self {
        case .unavailable: return String(localized: "Conversion is not available in this build.")
        case .unreadable: return String(localized: "Couldn't open this file.")
        }
    }
}
enum Direction { case androidToLive, liveToAndroid }
struct ConversionOutput: Identifiable, Hashable {
    static func == (lhs: Self, rhs: Self) -> Bool { lhs.id == rhs.id }
    func hash(into hasher: inout Hasher) { hasher.combine(id) }
    let id = UUID()
    let direction: Direction
    let files: [URL]
    let brand: String
    let image: UIImage?
}
