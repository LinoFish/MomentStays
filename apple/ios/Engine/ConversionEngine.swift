import Foundation

public struct ConversionRequest {
    /// Readable local files or directories. Apple inputs for Android export must include their paired movie.
    public let inputs: [URL]
    /// Writable directory outside the input directories.
    public let outputDirectory: URL
    /// The engine direction and Android vendor, as the core's batch plan decided them
    /// (`batch-plan` `direction` and `effective_options.android.vendor`).
    public let direction: String
    public let vendor: String
    /// Rows of an earlier scan of `inputs` (`scan` full rows); reused while the files are unchanged.
    public let scanRows: [[String: Any]]?
    public init(inputs: [URL], outputDirectory: URL, direction: String, vendor: String = "google", scanRows: [[String: Any]]? = nil) {
        self.inputs = inputs; self.outputDirectory = outputDirectory
        self.direction = direction; self.vendor = vendor; self.scanRows = scanRows
    }
}

public struct ConversionProgress {
    /// Completed active items and their total; total can be zero or change between implementations.
    public let completed: Int
    public let total: Int
    public let item: String
    public let status: String
    public let detail: String
    public init(completed: Int, total: Int, item: String, status: String, detail: String) {
        self.completed = completed; self.total = total; self.item = item; self.status = status; self.detail = detail
    }
}

public struct ConversionItem {
    public enum Status: String { case converted, resumed, skipped, failed }
    public let source: URL
    /// Published output directory when available, not necessarily a single media file.
    public let output: URL?
    public let status: Status
    public let detail: String
    public init(source: URL, output: URL?, status: Status, detail: String) {
        self.source = source; self.output = output; self.status = status; self.detail = detail
    }
}

public struct ConversionResult {
    /// Individual failures are represented here even when the overall operation succeeds.
    public let items: [ConversionItem]
    public let report: URL?
    /// What the finished rows mean, answered by the core in the same call (`batch-outcome`
    /// with `result_files`): per row `category`, `detail` and `result_files`.
    public let outcome: [String: Any]?
    public init(items: [ConversionItem], report: URL?, outcome: [String: Any]? = nil) {
        self.items = items; self.report = report; self.outcome = outcome
    }
}

public struct ConversionError: LocalizedError {
    public enum Code { case invalidRequest, unavailable, cancelled, failed }
    public let code: Code
    public let message: String
    public var errorDescription: String? { message }
    public init(code: Code, message: String) { self.code = code; self.message = message }
}

/// Cooperative, thread-safe cancellation for inspection. Create a new token for each operation.
public final class InspectionCancellation {
    private let lock = NSLock()
    private var cancelled = false
    public init() {}
    public func cancel() { lock.lock(); cancelled = true; lock.unlock() }
    public var isCancelled: Bool { lock.lock(); defer { lock.unlock() }; return cancelled }
}

public enum InspectionClassification { case motion, staticImage, unknown }

public struct InspectionResult {
    public let classification: InspectionClassification
    public let detail: String
    public init(classification: InspectionClassification, detail: String) {
        self.classification = classification; self.detail = detail
    }
}

/// Implementations return immediately, deliver progress and exactly one completion on the main
/// queue, with no progress after completion. Overall failure is distinct from item failures.
public protocol ConversionEngine {
    /// Inspect the original local file, not a thumbnail or transcoded representation.
    /// Return motion only on positive evidence; uncertain and unsupported inputs are unknown.
    /// A cancelled operation completes once with .cancelled; cancellation is cooperative.
    func inspect(input: URL, cancellation: InspectionCancellation,
                 completion: @escaping (Result<InspectionResult, ConversionError>) -> Void)
    func convert(request: ConversionRequest,
                 progress: @escaping (ConversionProgress) -> Void,
                 completion: @escaping (Result<ConversionResult, ConversionError>) -> Void)
}
