import Foundation
import Combine

enum MigrationPhotoFeature: String, CaseIterable, Identifiable {
    case live, hdr, burst, missingTime
    var id: String { rawValue }
    var title: String { self == .live ? "实况" : self == .hdr ? "HDR" : self == .burst ? "连拍" : "缺失时间" }
    func includes(_ item: PhotoQueueItem) -> Bool {
        switch self {
        case .live: return item.isMotion
        case .hdr: return item.hdr.localizedCaseInsensitiveContains("HDR")
        case .burst: return item.row.burst != nil
        case .missingTime: return item.row.captureTimeMissing == true
        }
    }
}

enum WorkspaceStep: Int, CaseIterable, Identifiable {
    case direction = 1, importPhotos, conversion, preview, results
    var id: Int { rawValue }
    var coreCode: String {
        switch self {
        case .direction: return "direction"
        case .importPhotos: return "import_photos"
        case .conversion: return "conversion"
        case .preview: return "preview"
        case .results: return "results"
        }
    }
    var title: String {
        switch self {
        case .direction: return "转换方向"
        case .importPhotos: return "导入照片"
        case .conversion: return "选择转换特性"
        case .preview: return "导出预览"
        case .results: return "执行结果"
        }
    }
    var detail: String {
        switch self {
        case .direction: return "选择来源与目标，确定可导入范围"
        case .importPhotos: return "添加照片，确定本轮范围"
        case .conversion: return "选择本轮要处理的照片特性"
        case .preview: return "检查预计输出，选择导出位置"
        case .results: return "查看执行进度与逐项结果"
        }
    }
    static func fromCore(_ name: String) -> WorkspaceStep {
        switch name {
        case "import_photos", "importPhotos", "import": return .importPhotos
        case "conversion", "features": return .conversion
        case "preview": return .preview
        case "results": return .results
        default: return .direction
        }
    }
}

enum CoreWorkflowAdvanceAction: Equatable {
    case goToStep(WorkspaceStep)
    case chooseOutput
    case approveAndStart

    static func decode(_ raw: [String: Any]?) -> CoreWorkflowAdvanceAction? {
        guard let kind = raw?["kind"] as? String else { return nil }
        switch kind {
        case "go_to_step":
            guard let step = raw?["step"] as? String else { return nil }
            return .goToStep(WorkspaceStep.fromCore(step))
        case "choose_output": return .chooseOutput
        case "approve_and_start": return .approveAndStart
        default: return nil
        }
    }
}

struct CoreWorkflowPrimaryAction: Equatable {
    let title: String
    let count: Int?
    let isStop: Bool
    let enabled: Bool
}

struct CoreWorkflowStepDecision: Equatable {
    let step: WorkspaceStep
    let canVisit: Bool
    let status: String
    let statusTitle: String
}

struct CoreWorkflowDecision: Equatable {
    let step: WorkspaceStep
    let furthestStep: WorkspaceStep
    let steps: [WorkspaceStep: CoreWorkflowStepDecision]
    let canGoBack: Bool
    let previousStep: WorkspaceStep?
    let canContinueImport: Bool
    let canReview: Bool
    let canApprove: Bool
    let canAdvance: Bool
    let canShortcutStart: Bool
    let advanceAction: CoreWorkflowAdvanceAction?
    let primaryAction: CoreWorkflowPrimaryAction
    let primaryActionHint: String

    func canVisit(_ step: WorkspaceStep) -> Bool { steps[step]?.canVisit ?? (step == .direction) }
    func statusTitle(_ step: WorkspaceStep) -> String { steps[step]?.statusTitle ?? (step == self.step ? "当前" : "待进行") }

    static let fallback = CoreWorkflowDecision(
        step: .direction, furthestStep: .direction,
        steps: [.direction: CoreWorkflowStepDecision(step: .direction, canVisit: true, status: "current", statusTitle: "当前")],
        canGoBack: false, previousStep: nil,
        canContinueImport: false, canReview: false, canApprove: false, canAdvance: false, canShortcutStart: false,
        advanceAction: nil,
        primaryAction: CoreWorkflowPrimaryAction(title: "导入照片", count: nil, isStop: false, enabled: false),
        primaryActionHint: "请选择左侧的方向卡片"
    )

    static func decode(_ raw: [String: Any]?) -> CoreWorkflowDecision {
        guard let raw = raw else { return .fallback }
        let step = WorkspaceStep.fromCore(raw["step"] as? String ?? "direction")
        let furthest = WorkspaceStep.fromCore(raw["furthest_step"] as? String ?? step.coreCode)
        var stepMap: [WorkspaceStep: CoreWorkflowStepDecision] = [:]
        for entry in raw["steps"] as? [[String: Any]] ?? [] {
            let s = WorkspaceStep.fromCore(entry["step"] as? String ?? "direction")
            stepMap[s] = CoreWorkflowStepDecision(
                step: s,
                canVisit: entry["can_visit"] as? Bool ?? (s == .direction),
                status: entry["status"] as? String ?? "upcoming",
                statusTitle: entry["status_title"] as? String ?? "待进行"
            )
        }
        let pa = raw["primary_action"] as? [String: Any]
        let primary = CoreWorkflowPrimaryAction(
            title: pa?["title"] as? String ?? raw["primary_action_title"] as? String ?? "导入照片",
            count: pa?["count"] as? Int,
            isStop: pa?["is_stop"] as? Bool ?? false,
            enabled: pa?["enabled"] as? Bool ?? false
        )
        return CoreWorkflowDecision(
            step: step, furthestStep: furthest, steps: stepMap,
            canGoBack: raw["can_go_back"] as? Bool ?? false,
            previousStep: (raw["previous_step"] as? String).map(WorkspaceStep.fromCore),
            canContinueImport: raw["can_continue_import"] as? Bool ?? false,
            canReview: raw["can_review"] as? Bool ?? false,
            canApprove: raw["can_approve"] as? Bool ?? false,
            canAdvance: raw["can_advance"] as? Bool ?? false,
            canShortcutStart: raw["can_shortcut_start"] as? Bool ?? false,
            advanceAction: CoreWorkflowAdvanceAction.decode(raw["advance_action"] as? [String: Any]),
            primaryAction: primary,
            primaryActionHint: raw["primary_action_hint"] as? String ?? ""
        )
    }
}

struct MigrationReviewSnapshot {
    let settings: ConversionSettings
    let readyIDs: Set<String>
    let originalRows: [ScanRow]
    let choice: UnconvertedExportChoice
    let originalsOutput: URL?
    let versions: [String:SourceVersion]
    let followsResults: Bool
}

enum TaskPhase: String {
    case idle, library, scanning, projecting, ready, converting, awaitingDecision, delivering, stopping, completed, stopped, failed
    var isBusy: Bool { [.library, .scanning, .projecting, .converting, .awaitingDecision, .delivering, .stopping].contains(self) }
}

enum PhotoState: String, CaseIterable {
    case ready, manual, inspect, converted, resumed, copied, skipped, failed, `static`
    var title: String {
        switch self {
        case .manual: return "手动处理"
        case .ready: return "待处理"
        case .inspect: return "需检查"
        case .converted: return "已转换"
        case .resumed: return "已有结果"
        case .copied: return "原样输出"
        case .skipped: return "已跳过"
        case .static: return "静态照片"
        case .failed: return "失败"
        }
    }
    var symbol: String {
        switch self {
        case .manual: return "hand.raised"
        case .ready: return "circle"
        case .inspect: return "exclamationmark.triangle"
        case .converted: return "checkmark.circle.fill"
        case .resumed: return "checkmark.circle"
        case .copied: return "doc.on.doc"
        case .skipped: return "minus.circle"
        case .static: return "photo"
        case .failed: return "exclamationmark.circle.fill"
        }
    }
}

struct PhotoQueueItem: Identifiable {
    let source: URL
    let relative: String
    let isMotion: Bool
    let manufacturer: String
    let manufacturerDetail: String
    let hdr: String
    let cover: String
    let scanDetail: String
    let row: ScanRow
    // From the shared core (`queue-state`): fixed by the scan row and allowsStaticHDR.
    let initialState: PhotoState
    let isConvertible: Bool
    let isStaticHDR: Bool
    var resultState: PhotoState?
    var resultDetail: String?
    var originalDelivery: String? = nil
    var originalExportState: PhotoState? = nil
    var originalExportOutput: String? = nil
    var id: String { source.path }
    var name: String { source.lastPathComponent }
    let allowsStaticHDR: Bool
    var requiresManualFrame: Bool { cover == "未确定（需选帧）" }
    var state: PhotoState { resultState ?? initialState }
    var detail: String { resultDetail?.isEmpty == false ? resultDetail! : scanDetail }

    func category(settings: ConversionSettings) -> PhotoState { Self.categories([self], settings: settings)[0] }
    static func categories(_ items: [PhotoQueueItem], settings: ConversionSettings) -> [PhotoState] {
        coreQueueStates(items.map { (row: $0.row, allowsStaticHDR: $0.allowsStaticHDR, resultState: $0.resultState) }, settings: settings).map(\.category)
    }

    init(_ row: ScanRow, allowsStaticHDR: Bool = true) {
        self.init(row, allowsStaticHDR: allowsStaticHDR, state: Self.coreQueueStates([(row: row, allowsStaticHDR: allowsStaticHDR, resultState: nil)], settings: ConversionSettings())[0])
    }
    private init(_ row: ScanRow, allowsStaticHDR: Bool, state: CoreQueueState) {
        self.allowsStaticHDR = allowsStaticHDR; self.row = row
        source = row.source; relative = row.relative; isMotion = row.isMotion
        manufacturer = row.manufacturer; manufacturerDetail = row.manufacturerDetail
        hdr = row.hdr; cover = row.cover; scanDetail = row.detail
        initialState = state.initialState; isConvertible = state.isConvertible; isStaticHDR = state.isStaticHDR
    }
    func sameQueueFacts(_ other: PhotoQueueItem) -> Bool {
        resultState == other.resultState && initialState == other.initialState && allowsStaticHDR == other.allowsStaticHDR &&
            isMotion == other.isMotion && cover == other.cover && (row.burst == nil) == (other.row.burst == nil) && source == other.source
    }
    static func make(_ rows: [(row: ScanRow, allowsStaticHDR: Bool)]) -> [PhotoQueueItem] {
        let states = coreQueueStates(rows.map { (row: $0.row, allowsStaticHDR: $0.allowsStaticHDR, resultState: nil) }, settings: ConversionSettings())
        return zip(rows, states).map { PhotoQueueItem($0.0.row, allowsStaticHDR: $0.0.allowsStaticHDR, state: $0.1) }
    }
}

struct CoreQueueState: Equatable {
    let isStaticHDR: Bool
    let isConvertible: Bool
    let initialState: PhotoState
    let category: PhotoState
    static let unavailable = CoreQueueState(isStaticHDR: false, isConvertible: false, initialState: .inspect, category: .inspect)
}

extension PhotoQueueItem {
    static func coreQueueStates(_ entries: [(row: ScanRow, allowsStaticHDR: Bool, resultState: PhotoState?)],
                                settings: ConversionSettings) -> [CoreQueueState] {
        guard !entries.isEmpty else { return [] }
        let options: [String:Any] = ["direction":settings.direction.rawValue,"missing_time":settings.missingTime.rawValue,"export_mode":settings.exportMode.rawValue]
        let customCovers = settings.direction == .toApple && settings.coverSelections?.isEmpty == false
        let rows: [[String:Any]] = entries.map { entry in
            let row = entry.row, id = row.source.path
            var v: [String:Any] = ["hdr":row.hdr,"motion":row.isMotion,"static":row.confirmedStatic,
                "allows_static_hdr":entry.allowsStaticHDR,"cover":row.cover,
                "manual_cover":settings.manualCovers?[id] != nil,"custom_cover":customCovers && settings.coverIndex(for:row.source) != nil,
                "manual_midpoint":settings.manualMidpoints?[id] == true]
            if let kind = row.hdrKind { v["hdr_kind"] = kind }
            if let burst = row.burst { v["burst_supported"] = burst.supported }
            if let state = entry.resultState { v["result_state"] = state.rawValue }
            return v
        }
        do {
            let reply = try RustCore.engine(["mode":"queue-state","settings":options,"items":rows])
            guard let states = reply["states"] as? [[String:Any]], states.count == entries.count else { throw Failure("Rust engine: invalid queue states") }
            return try states.map { v in
                guard let staticHDR = v["static_hdr"] as? Bool, let convertible = v["convertible"] as? Bool,
                      let initial = (v["initial_state"] as? String).flatMap(PhotoState.init(rawValue:)),
                      let category = (v["category"] as? String).flatMap(PhotoState.init(rawValue:)) else { throw Failure("Rust engine: invalid queue states") }
                return CoreQueueState(isStaticHDR: staticHDR, isConvertible: convertible, initialState: initial, category: category)
            }
        } catch {
            return entries.map { _ in .unavailable }
        }
    }
}

struct ReportEntry: Identifiable {
    let id: Int; let source: String; let output: String?; let state: PhotoState; let detail: String
}

struct ConversionReport {
    let url: URL?; let counts: [String: Int]; let entries: [ReportEntry]; let cancelled: Bool; let summary: String; let status: String
    init(_ outcome: BatchOutcome) {
        url = outcome.report; cancelled = outcome.cancelled
        let v = CoreBatchOutcome.reply(outcome)
        counts = v["counts"] as? [String:Int] ?? outcome.counts
        entries = (v["items"] as? [[String:Any]] ?? []).enumerated().map { index, item in
            ReportEntry(id: index, source: item["source"] as? String ?? "", output: item["output"] as? String,
                        state: (item["category"] as? String).flatMap(PhotoState.init(rawValue:)) ?? .failed,
                        detail: item["detail"] as? String ?? "")
        }
        summary = v["summary"] as? String ?? ""; status = v["status"] as? String ?? ""
    }
}

extension CoreBatchOutcome {
    static func jobSettings(_ settings: ConversionSettings, targets: [(motion: Bool, burst: Bool, manualMidpoint: Bool)]) throws -> ConversionSettings {
        let v = try RustCore.engine(["mode":"batch-job-settings","targets":targets.map { ["motion":$0.motion,"burst":$0.burst,"manual_midpoint":$0.manualMidpoint] }])
        var result = settings
        if let mode = v["export_mode"] as? String { result.exportMode = CoreConversionSettings.choice(mode) }
        if let track = v["track"] as? String { result.track = CoreConversionSettings.choice(track) }
        if v["clear_covers"] as? Bool == true { result.coverSelections = nil; result.manualCovers = nil }
        if let time = v["missing_time"] as? String { result.missingTime = CoreConversionSettings.choice(time) }
        return result
    }
}

// All mutations are main-queue confined. No NSWindow, photo picker, or file dialog
// is owned here; a future iOS host supplies its own platform actions/presenter.
enum PhotoQueueScope: String, CaseIterable, Identifiable {
    case ready, manual, completed, all, still, attention
    var id: String { rawValue }
    var title: String {
        switch self {
        case .all: return "全部"
        case .manual: return "手动处理"
        case .ready: return "待处理"
        case .still: return "静态照片"
        case .completed: return "已处理"
        case .attention: return "需检查"
        }
    }
    var symbol: String {
        switch self {
        case .all: return "photo.on.rectangle"
        case .manual: return "hand.raised"
        case .ready: return "circle"
        case .still: return "photo"
        case .completed: return "checkmark.circle"
        case .attention: return "exclamationmark.circle"
        }
    }
    var emptyTitle: String {
        switch self {
        case .all: return "照片会显示在这里"
        case .manual: return "没有待手动处理的照片"
        case .ready: return "暂无可转换照片"
        case .still: return "当前来源中没有静态照片"
        case .completed: return "暂无已转换结果"
        case .attention: return "没有需要检查的照片"
        }
    }
    func includes(category: PhotoState) -> Bool {
        switch self {
        case .all: return true
        case .manual: return category == .manual
        case .ready: return category == .ready
        case .still: return category == .static
        case .completed: return category == .converted
        case .attention: return category == .inspect
        }
    }
}

/// Isolated observable state for high-frequency scan/conversion/delivery progress.
final class WorkspaceProgressState: ObservableObject {
    @Published private(set) var status = "选择照片或文件夹，开始转换"
    @Published private(set) var currentFile = ""
    @Published private(set) var progress: Double?

    private var pendingStatus: String?
    private var pendingCurrentFile: String?
    private var pendingProgress: Double??
    private var lastPublishUptime: UInt64 = 0
    private var flushWorkItem: DispatchWorkItem?
    private let throttleIntervalNS: UInt64 = 90_000_000 // 90 ms

    func updateImmediate(status: String? = nil, currentFile: String? = nil, progress: Double?? = nil) {
        flushWorkItem?.cancel(); flushWorkItem = nil
        pendingStatus = nil; pendingCurrentFile = nil; pendingProgress = nil
        if let s = status, self.status != s { self.status = s }
        if let f = currentFile, self.currentFile != f { self.currentFile = f }
        if let p = progress, self.progress != p { self.progress = p }
        lastPublishUptime = DispatchTime.now().uptimeNanoseconds
    }

    func updateThrottled(status: String? = nil, currentFile: String? = nil, progress: Double?? = nil) {
        if let s = status { pendingStatus = s }
        if let f = currentFile { pendingCurrentFile = f }
        if let p = progress { pendingProgress = p }
        let now = DispatchTime.now().uptimeNanoseconds
        let elapsed = now >= lastPublishUptime ? now - lastPublishUptime : throttleIntervalNS
        if elapsed >= throttleIntervalNS { flushPending(); return }
        guard flushWorkItem == nil else { return }
        let item = DispatchWorkItem { [weak self] in self?.flushPending() }
        flushWorkItem = item
        DispatchQueue.main.asyncAfter(deadline: .now() + .nanoseconds(Int(throttleIntervalNS - elapsed)), execute: item)
    }

    func flushPending() {
        flushWorkItem?.cancel(); flushWorkItem = nil
        let s = pendingStatus; pendingStatus = nil; let f = pendingCurrentFile; pendingCurrentFile = nil; let p = pendingProgress; pendingProgress = nil
        if let s = s, self.status != s { self.status = s }
        if let f = f, self.currentFile != f { self.currentFile = f }
        if let p = p, self.progress != p { self.progress = p }
        lastPublishUptime = DispatchTime.now().uptimeNanoseconds
    }
}

/// Cached derived state from one Rust `ms_workspace_call(op: "plan")` call.
private final class CoreWorkspacePlan {
    struct Item {
        let item: PhotoQueueItem; let category: PhotoState; let displayState: PhotoState; let blockingReason: String?
        let isMigrationReady: Bool; let previewRisk: Bool
        let anticipatedStatus: String; let expectedResources: String; let anticipatedTime: String?; let planSummary: String
    }
    struct Burst { let signature: String; let selectedCount: Int; let choice: BurstChoice; let blockingReason: String?; let isSelected: Bool }
    var revision = -1
    var byID: [String: Item] = [:]; var burstsByID: [String: Burst] = [:]; var selectedBurstGroups: [BurstGroup] = []
    var migrationScopeItems: [PhotoQueueItem] = []; var migrationReadyItems: [PhotoQueueItem] = []; var migrationUnconvertedItems: [PhotoQueueItem] = []
    var visible: [PhotoQueueScope: [PhotoQueueItem]] = [:]
    var hiddenSelectionCount = 0; var motionCount = 0; var issueCount = 0
    var availableLive = false; var availableBurst = false; var availableHonorEHDR = false; var availableHDR = false
    var availableTime = false; var availableMetadataTime = false; var isTimeOnlyWorkspace = false
    var canReviewMigration = false; var canApproveMigration = false; var unconvertedNeedsFolder = false; var sourceSignature: Int?
    var workflow: CoreWorkflowDecision = .fallback

    func reset(_ rev: Int, clearItems: Bool = true) {
        revision = rev
        if clearItems {
            sourceSignature = nil
            byID = [:]
        }
        burstsByID = [:]; selectedBurstGroups = []
        migrationScopeItems = []; migrationReadyItems = []; migrationUnconvertedItems = []
        visible = [:]
        hiddenSelectionCount = 0; motionCount = 0; issueCount = 0
        availableLive = false; availableBurst = false; availableHonorEHDR = false; availableHDR = false
        availableTime = false; availableMetadataTime = false; isTimeOnlyWorkspace = false
        canReviewMigration = false; canApproveMigration = false; unconvertedNeedsFolder = false
        workflow = .fallback
    }
}

final class WorkspaceModel: ObservableObject {
    let progressState = WorkspaceProgressState()
    @Published private(set) var settings = ConversionSettings() { didSet { derivedRevision &+= 1 } }
    @Published private(set) var phase: TaskPhase = .idle { didSet { derivedRevision &+= 1 } }
    @Published private(set) var sources: [URL] = []
    @Published private(set) var sourceLabel = "尚未选择原片"
    @Published private(set) var output: URL? { didSet { derivedRevision &+= 1 } }
    @Published private(set) var items: [PhotoQueueItem] = [] {
        didSet {
            if !suppressItemsRevision { itemsRevision &+= 1 }
            derivedRevision &+= 1
        }
    }
    @Published private(set) var burstGroups: [BurstGroup] = [] {
        didSet { burstMembership = Self.membership(burstGroups); itemsRevision &+= 1; derivedRevision &+= 1 }
    }
    @Published var burstReviewPresented = false
    @Published private(set) var queueScope: PhotoQueueScope = .ready { didSet { derivedRevision &+= 1 } }
    @Published var selection: String?
    @Published private(set) var selectedIDs: Set<String> = [] { didSet { derivedRevision &+= 1 } }
    @Published private(set) var hasExplicitSelection = false { didSet { derivedRevision &+= 1 } }
    private var candidateCapabilityCache: [String:CandidateCapability] = [:]
    @Published private var availableCoverCandidateVersions: [String:SourceVersion] = [:]
    @Published private(set) var notice: String?
    @Published private(set) var report: ConversionReport? { didSet { derivedRevision &+= 1 } }
    @Published var errorMessage: String?
    @Published var deliverySummary = "" { didSet { derivedRevision &+= 1 } }
    @Published var librarySummary = ""
    @Published var libraryMonitoring = false
    @Published var shareReady = false
    @Published var sharing = false { didSet { derivedRevision &+= 1 } }
    @Published var recentTasksAvailable = false
    @Published var recentOutput: URL?
    @Published var workspaceStep: WorkspaceStep = .direction {
        didSet {
            if workspaceStep.rawValue > furthestWorkflowStep.rawValue { furthestWorkflowStep = workspaceStep }
            derivedRevision &+= 1
        }
    }
    private(set) var furthestWorkflowStep: WorkspaceStep = .direction { didSet { derivedRevision &+= 1 } }
    @Published private(set) var resultScopeIDs: Set<String>?
    @Published var detailExpanded = false
    @Published var previewVisible = false
    @Published var sourceMenuRequested = false
    @Published private(set) var migrationTargetConfirmed = false { didSet { derivedRevision &+= 1 } }
    @Published var migrationReviewPresented = false
    @Published var migrationFeatureFilters: Set<MigrationPhotoFeature> = [] { didSet { derivedRevision &+= 1 } }
    @Published var migrationSearch = "" { didSet { derivedRevision &+= 1 } }
    @Published var migrationSearchExpanded = false
    @Published var migrationSource: String? { didSet { derivedRevision &+= 1 } }
    @Published var unconvertedExport: UnconvertedExportChoice = .none { didSet { derivedRevision &+= 1 } }
    @Published var unconvertedExportLocation: UnconvertedExportChoice = .sameLocation
    @Published var unconvertedOutput: URL? { didSet { derivedRevision &+= 1 } }
    @Published var resultExportAvailable = false
    @Published var reviewedMigration: MigrationReviewSnapshot?
    private(set) var isPreview = false

    private var derivedRevision = 0
    private var itemsRevision = 0
    private var syncedItemsRevision = -1
    private var suppressItemsRevision = false
    private(set) var workspaceSyncItemsCount = 0
    private(set) var queueStateEvalCount = 0
    private var pendingResultUpdates: [Int: (state: PhotoState, detail: String)] = [:]
    private var resultFlushWorkItem: DispatchWorkItem?
    private let resultFlushInterval: TimeInterval = 0.10 // 100 ms coalescing frame
    private let workspaceSession = RustCore.WorkspaceSession()
    private let corePlan = CoreWorkspacePlan()
    private var burstMembership: [String:Int] = [:]
    private var followsConversionResults = false
    private var manualVersions: [String: SourceVersion] = [:]
    private var selectionVersions: [String: SourceVersion] = [:]
    private struct CandidateCapability { let version: SourceVersion; let request: UUID; var available: Bool? }
    private static let candidateQueue = DispatchQueue(label:"MomentStays.cover-capabilities",qos:.utility)
    private static let manualHashQueue = DispatchQueue(label:"MomentStays.manual-frame-hash",qos:.userInitiated)
    private var manualFrameRequest: UUID?; private var noticeAfterScan: String?

    var prepareConversion: (ConversionSettings, URL) throws -> URL = { _, output in output }
    var onConversionFinished: (BatchOutcome, ConversionSettings) -> Void = { _, _ in }
    var presentExistingOutput: ExistingOutputPresenter = { _, _, reply in reply(.cancel) }
    var cancelPlatformActivity: () -> Void = {}
    private let service: ConversionServing
    private var token = StopToken(); private var operation = UUID()
    private var scanComplete = false { didSet { derivedRevision &+= 1 } }
    private var inspectionActive = false; private var rowIndices: [String: Int] = [:]
    private var sourceOrigins: [String: LibraryOrigin] = [:] { didSet { itemsRevision &+= 1; derivedRevision &+= 1 } }
    private var coverVersions: [String:SourceVersion] = [:]
    private struct OutputChoice { let destination: OutputDestination; let confirmed: Bool?; let folder: URL?; let albumID: String?; let albumTitle: String }
    private var outputChoices: [ConversionDirection:OutputChoice] = [:]

    init(service: ConversionServing = ConversionService()) { self.service = service }

    // MARK: - Unified Rust Derived Plan

    private var plan: CoreWorkspacePlan {
        if corePlan.revision != derivedRevision { rebuildCorePlan() }
        return corePlan
    }

    private func burstChoiceJSON(_ map: [String: BurstChoice]?) -> [String: Any] {
        (map ?? [:]).mapValues {
            var d: [String: Any] = ["signature": $0.signature, "independent": $0.independent]
            if let rep = $0.representative { d["representative"] = rep }
            return d
        }
    }
    private func burstGroupJSON(_ g: BurstGroup) -> [String: Any] {
        var d: [String: Any] = ["id": g.id, "signature": g.signature, "supported": g.supported, "ordered": g.ordered, "reason": g.reason, "members": g.members.map { ["source": $0.source] }]
        if let rep = g.representative { d["representative"] = rep }
        return d
    }
    private func decodeBurstChoice(_ raw: [String: Any]?, fallback: BurstGroup) -> BurstChoice {
        guard let raw = raw, let sig = raw["signature"] as? String else {
            return BurstChoice(signature: fallback.signature, representative: fallback.representative)
        }
        return BurstChoice(signature: sig, representative: raw["representative"] as? String, independent: raw["independent"] as? Bool ?? false)
    }

    private func decodePlanItem(_ item: PhotoQueueItem, _ r: [String: Any]) -> CoreWorkspacePlan.Item {
        CoreWorkspacePlan.Item(item: item,
            category: (r["category"] as? String).flatMap(PhotoState.init(rawValue:)) ?? .inspect,
            displayState: (r["display_state"] as? String).flatMap(PhotoState.init(rawValue:)) ?? .inspect,
            blockingReason: r["blocking_reason"] as? String,
            isMigrationReady: r["is_migration_ready"] as? Bool ?? false, previewRisk: r["preview_risk"] as? Bool ?? false,
            anticipatedStatus: r["anticipated_status"] as? String ?? "", expectedResources: r["expected_resources"] as? String ?? "",
            anticipatedTime: r["anticipated_time"] as? String, planSummary: r["plan_summary"] as? String ?? "")
    }

    private func itemPayload(_ item: PhotoQueueItem) -> [String: Any] {
        let id = item.id
        var v: [String: Any] = ["id": id, "name": item.name, "relative": item.relative, "manufacturer": item.manufacturer,
            "detail": item.detail, "hdr": item.hdr, "motion": item.isMotion, "static": item.row.confirmedStatic,
            "allows_static_hdr": item.allowsStaticHDR, "cover": item.cover, "extension": item.source.pathExtension.lowercased(),
            "has_origin": sourceOrigins[id] != nil,
            "original_stem": PhotoTimeRepair.stem(sourceOrigins[id]?.filename ?? item.name)]
        if let k = item.row.hdrKind { v["hdr_kind"] = k }
        if let b = item.row.burst { v["burst"] = ["supported": b.supported, "reason": b.reason] }
        if let m = item.row.captureTimeMissing { v["capture_time_missing"] = m }
        if let s = item.row.privateHDRSupported { v["private_hdr_supported"] = s }
        if let r = item.row.privateHDRReason { v["private_hdr_reason"] = r }
        if let st = item.resultState { v["result_state"] = st.rawValue }
        return v
    }

    private func enqueueResultUpdate(index: Int, state: PhotoState, detail: String, immediate: Bool = false) {
        pendingResultUpdates[index] = (state, detail)
        if immediate {
            flushPendingResultUpdates()
            return
        }
        guard resultFlushWorkItem == nil else { return }
        let work = DispatchWorkItem { [weak self] in self?.flushPendingResultUpdates() }
        resultFlushWorkItem = work
        DispatchQueue.main.asyncAfter(deadline: .now() + resultFlushInterval, execute: work)
    }

    private func flushPendingResultUpdates() {
        resultFlushWorkItem?.cancel()
        resultFlushWorkItem = nil
        guard !pendingResultUpdates.isEmpty else { return }
        let batch = pendingResultUpdates
        pendingResultUpdates.removeAll(keepingCapacity: true)
        var delta: [[String: Any]] = []
        delta.reserveCapacity(batch.count)
        suppressItemsRevision = true
        for (index, update) in batch {
            guard items.indices.contains(index) else { continue }
            items[index].resultState = update.state
            items[index].resultDetail = update.detail
            delta.append(["index": index, "result_state": update.state.rawValue, "detail": update.detail])
        }
        suppressItemsRevision = false
        if syncedItemsRevision == itemsRevision && !delta.isEmpty {
            _ = try? workspaceSession.call(["op": "update_item_results", "updates": delta], annotateMessages: false)
        }
    }

    private func clearItemResults(indices: [Int]? = nil) {
        resultFlushWorkItem?.cancel()
        resultFlushWorkItem = nil
        pendingResultUpdates.removeAll(keepingCapacity: true)
        let targets = indices ?? Array(items.indices)
        guard !targets.isEmpty else { return }
        suppressItemsRevision = true
        for index in targets where items.indices.contains(index) {
            items[index].resultState = nil
            items[index].resultDetail = nil
        }
        suppressItemsRevision = false
        if syncedItemsRevision == itemsRevision {
            if let indices = indices {
                _ = try? workspaceSession.call(["op": "update_item_results", "reset": true, "indices": indices], annotateMessages: false)
            } else {
                _ = try? workspaceSession.call(["op": "update_item_results", "reset": true], annotateMessages: false)
            }
        }
    }

    private func rebuildCorePlan() {
        let needsItemSync = itemsRevision != syncedItemsRevision
        corePlan.reset(derivedRevision, clearItems: needsItemSync)
        if needsItemSync {
            let itemsPayload = items.map(itemPayload)
            guard (try? workspaceSession.call(["op": "sync_items", "items": itemsPayload,
                "burst_groups": burstGroups.map(burstGroupJSON)], annotateMessages: false)) != nil else { return }
            workspaceSyncItemsCount &+= 1
            syncedItemsRevision = itemsRevision
        }
        let customCoverIDs: [String]
        if settings.direction == .toApple, let selections = settings.coverSelections, !selections.isEmpty {
            customCoverIDs = items.compactMap { settings.coverIndex(for: $0.source) != nil ? $0.id : nil }
        } else {
            customCoverIDs = []
        }
        let manualCoverIDs = settings.manualCovers.map { Array($0.keys) } ?? []
        let manualMidpointIDs = settings.manualMidpoints?.compactMap { $0.value ? $0.key : nil } ?? []
        var sp: [String: Any] = ["direction": settings.direction.rawValue, "destination": settings.destination.rawValue,
            "output_confirmed": settings.outputConfirmed == true, "export_mode": settings.exportMode.rawValue,
            "track": settings.track.rawValue, "missing_time": settings.missingTime.rawValue, "container": settings.container.rawValue,
            "legacy_hdr": settings.legacyHDR, "honor_ehdr": settings.honorEHDR ?? false, "honor_ehdr_enabled": settings.honorEHDREnabled,
            "private_hdr_experiment_available": settings.privateHDRExperimentAvailable, "private_hdr_experiment_enabled": settings.privateHDRExperimentEnabled]
        if let v = settings.burstConversion { sp["burst_conversion"] = v }
        if let v = settings.liveConversion { sp["live_conversion"] = v }
        if let v = settings.photoTimeRepair { sp["photo_time_repair"] = v }
        if let v = settings.photoTimeSynthetic { sp["photo_time_synthetic"] = v }
        if let v = settings.photoTimeZone { sp["photo_time_zone"] = v }
        var req: [String: Any] = ["op": "plan", "diff_items": true, "settings": sp,
            "burst_choices": burstChoiceJSON(settings.burstChoices),
            "manual_cover_ids": manualCoverIDs, "custom_cover_ids": customCoverIDs, "manual_midpoint_ids": manualMidpointIDs,
            "queue_scope": queueScope.rawValue, "feature_filters": migrationFeatureFilters.map(\.rawValue), "search": migrationSearch,
            "unconverted_export": unconvertedExport.rawValue, "unconverted_output_set": unconvertedOutput != nil,
            "migration_target_confirmed": migrationTargetConfirmed, "scan_complete": scanComplete, "is_busy": isBusy, "sharing": sharing,
            "output_is_chosen": outputIsChosen, "manual_plan_active": false,
            "manual_preparation": false, "manual_prompt_presented": false, "default_time_zone": TimeZone.current.identifier,
            "workspace_step": workspaceStep.coreCode, "furthest_step": furthestWorkflowStep.coreCode,
            "execution_active": executionActive, "stopping": phase == .stopping,
            "has_results": report != nil || !deliverySummary.isEmpty,
            "capabilities": ["photos_library": true, "system_share": true]]
        if let src = migrationSource { req["source_filter"] = src }
        guard let reply = try? workspaceSession.call(req) else { return }

        func pick(_ key: String) -> [PhotoQueueItem] { (reply[key] as? [Int] ?? []).compactMap { items.indices.contains($0) ? items[$0] : nil } }
        if reply["items_mode"] as? String == "delta", let changedItems = reply["changed_items"] as? [[String: Any]] {
            for r in changedItems {
                if let idx = r["index"] as? Int, items.indices.contains(idx) {
                    let item = items[idx]
                    corePlan.byID[item.id] = decodePlanItem(item, r)
                }
            }
        } else if let rawItems = reply["items"] as? [[String: Any]], rawItems.count == items.count {
            corePlan.byID.removeAll(keepingCapacity: true)
            for (item, r) in zip(items, rawItems) where corePlan.byID[item.id] == nil {
                corePlan.byID[item.id] = decodePlanItem(item, r)
            }
        }
        if let rawBursts = reply["bursts"] as? [[String: Any]], rawBursts.count == burstGroups.count {
            for (g, r) in zip(burstGroups, rawBursts) {
                corePlan.burstsByID[g.id] = CoreWorkspacePlan.Burst(signature: g.signature, selectedCount: r["selected_count"] as? Int ?? 0,
                    choice: decodeBurstChoice(r["choice"] as? [String: Any], fallback: g),
                    blockingReason: r["blocking_reason"] as? String, isSelected: r["is_selected"] as? Bool ?? false)
            }
        }
        corePlan.selectedBurstGroups = (reply["selected_burst_indices"] as? [Int] ?? []).compactMap { burstGroups.indices.contains($0) ? burstGroups[$0] : nil }
        corePlan.migrationScopeItems = pick("migration_scope_indices"); corePlan.migrationReadyItems = pick("migration_ready_indices")
        corePlan.migrationUnconvertedItems = pick("migration_unconverted_indices")
        if let rawVis = reply["visible_indices"] as? [String: [Int]] {
            for scope in PhotoQueueScope.allCases { corePlan.visible[scope] = (rawVis[scope.rawValue] ?? []).compactMap { items.indices.contains($0) ? items[$0] : nil } }
        }
        corePlan.hiddenSelectionCount = reply["hidden_selection_count"] as? Int ?? 0
        corePlan.motionCount = reply["motion_count"] as? Int ?? 0; corePlan.issueCount = reply["issue_count"] as? Int ?? 0
        corePlan.availableLive = reply["available_live"] as? Bool ?? false; corePlan.availableBurst = reply["available_burst"] as? Bool ?? false
        corePlan.availableHonorEHDR = reply["available_honor_ehdr"] as? Bool ?? false; corePlan.availableHDR = reply["available_hdr"] as? Bool ?? false
        corePlan.availableTime = reply["available_time"] as? Bool ?? false; corePlan.availableMetadataTime = reply["available_metadata_time"] as? Bool ?? false
        corePlan.isTimeOnlyWorkspace = reply["is_time_only_workspace"] as? Bool ?? false
        corePlan.canReviewMigration = reply["can_review_migration"] as? Bool ?? false
        corePlan.unconvertedNeedsFolder = reply["unconverted_needs_folder"] as? Bool ?? false
        corePlan.canApproveMigration = reply["can_approve_migration"] as? Bool ?? false
        corePlan.workflow = CoreWorkflowDecision.decode(reply["workflow"] as? [String: Any])
    }

    // MARK: - Five-Step Workflow State Machine (Rust-backed)

    var executionActive: Bool {
        let phases: [TaskPhase] = [.converting, .awaitingDecision, .delivering, .stopping]
        return phases.contains(phase) || sharing
    }

    var workflow: CoreWorkflowDecision { plan.workflow }

    private func workflowFactsJSON() -> [String: Any] {
        let p = plan
        return [
            "capabilities": ["photos_library": true, "system_share": true],
            "target_confirmed": migrationTargetConfirmed,
            "scan_complete": scanComplete,
            "is_busy": isBusy,
            "execution_active": executionActive,
            "stopping": phase == .stopping,
            "sharing": sharing,
            "items_count": items.count,
            "explicit_empty": hasExplicitSelection && selectedIDs.isEmpty,
            "scope_count": p.migrationScopeItems.count,
            "ready_count": p.migrationReadyItems.count,
            "unconverted_count": p.migrationUnconvertedItems.count,
            "unconverted_export": unconvertedExport.rawValue,
            "unconverted_export_enabled": unconvertedExport != .none,
            "unconverted_needs_folder": p.unconvertedNeedsFolder,
            "unconverted_output_set": unconvertedOutput != nil,
            "output_chosen": outputIsChosen,
            "has_results": report != nil || !deliverySummary.isEmpty,
            "is_time_only_workspace": p.isTimeOnlyWorkspace,
        ]
    }

    @discardableResult
    private func applyWorkflowTransition(_ action: String, targetStep: WorkspaceStep? = nil) -> CoreWorkflowAdvanceAction? {
        var req: [String: Any] = [
            "op": "workflow-transition",
            "action": action,
            "workspace_step": workspaceStep.coreCode,
            "furthest_step": furthestWorkflowStep.coreCode,
            "facts": workflowFactsJSON(),
        ]
        if let targetStep = targetStep { req["target_step"] = targetStep.coreCode }
        guard let reply = try? workspaceSession.call(req, annotateMessages: false) else { return nil }
        if let nextStepRaw = reply["step"] as? String {
            let nextStep = WorkspaceStep.fromCore(nextStepRaw)
            if workspaceStep != nextStep { workspaceStep = nextStep }
        }
        if let nextFurthestRaw = reply["furthest_step"] as? String {
            let nextFurthest = WorkspaceStep.fromCore(nextFurthestRaw)
            if furthestWorkflowStep != nextFurthest { furthestWorkflowStep = nextFurthest }
        }
        return CoreWorkflowAdvanceAction.decode(reply["advance_action"] as? [String: Any])
    }

    func visitWorkflowStep(_ step: WorkspaceStep) { _ = applyWorkflowTransition("visit", targetStep: step) }
    func goBackWorkflowStep() { _ = applyWorkflowTransition("back") }
    func advanceWorkflowStep() -> CoreWorkflowAdvanceAction? { applyWorkflowTransition("advance") }
    func handleWorkflowRunStarted() { _ = applyWorkflowTransition("run_started") }
    func handleWorkflowSourcesEmptied() { _ = applyWorkflowTransition("sources_emptied") }
    func handleWorkflowDirectionChanged() { _ = applyWorkflowTransition("direction_changed") }
    func openWorkflowSettings() { _ = applyWorkflowTransition("open_settings") }
    func openWorkflowReview() { _ = applyWorkflowTransition("open_review") }

    var sourceSignature: Int {
        if let value = plan.sourceSignature { return value }
        var hasher = Hasher()
        for item in items { hasher.combine(item.id); hasher.combine(item.row.version?.manualSignature ?? "") }
        let value = hasher.finalize(); plan.sourceSignature = value
        return value
    }

    // MARK: - Burst Group Rules (Rust-backed)

    private static func membership(_ groups: [BurstGroup]) -> [String:Int] {
        var result: [String:Int] = [:]
        for (index,group) in groups.enumerated() { for member in group.members where result[member.source] == nil { result[member.source] = index } }
        return result
    }
    func burstGroup(containing id: String) -> BurstGroup? {
        guard let index = burstMembership[id], burstGroups.indices.contains(index) else { return nil }
        return burstGroups[index]
    }
    private func fallbackBurstInfo(_ group: BurstGroup) -> CoreWorkspacePlan.Burst {
        if let cached = plan.burstsByID[group.id], cached.signature == group.signature { return cached }
        if let r = try? RustCore.workspace(["op": "burst-info", "group": burstGroupJSON(group), "burst_choices": burstChoiceJSON(settings.burstChoices),
            "has_explicit_selection": hasExplicitSelection, "selected_ids": Array(selectedIDs), "direction": settings.direction.rawValue]) {
            return CoreWorkspacePlan.Burst(signature: group.signature, selectedCount: r["selected_count"] as? Int ?? 0,
                choice: decodeBurstChoice(r["choice"] as? [String: Any], fallback: group),
                blockingReason: r["blocking_reason"] as? String, isSelected: r["is_selected"] as? Bool ?? false)
        }
        return CoreWorkspacePlan.Burst(signature: group.signature, selectedCount: 0,
            choice: BurstChoice(signature: group.signature, representative: group.representative), blockingReason: nil, isSelected: false)
    }
    func burstChoice(_ group: BurstGroup) -> BurstChoice { fallbackBurstInfo(group).choice }
    func setBurstChoice(_ group: BurstGroup, representative: String? = nil, independent: Bool? = nil) {
        guard !isBusy, !sharing else { return }
        var req: [String: Any] = ["op": "burst-choice-update", "group": burstGroupJSON(group),
            "burst_groups": burstGroups.map(burstGroupJSON), "burst_choices": burstChoiceJSON(settings.burstChoices)]
        if let rep = representative { req["representative"] = rep }
        if let ind = independent { req["independent"] = ind }
        guard let reply = try? RustCore.workspace(req), reply["updated"] as? Bool == true else { return }
        let choice = decodeBurstChoice(reply["choice"] as? [String: Any], fallback: group)
        updateSettings { $0.burstChoices = ($0.burstChoices ?? [:]).merging([group.id: choice], uniquingKeysWith: { _, new in new }) }
    }
    func selectBurst(_ group: BurstGroup, selected: Bool) {
        applySelectionTransition(["action": "select_burst", "migration_scope_ids": migrationScopeItems.map(\.id),
            "member_ids": group.members.map(\.source), "selected": selected], preferDiskVersion: Set(group.members.map(\.source)))
    }
    func setBurstMember(_ member: BurstMember, selected: Bool) {
        applySelectionTransition(["action": "set_burst_member", "migration_scope_ids": migrationScopeItems.map(\.id),
            "member_id": member.source, "selected": selected], preferDiskVersion: [member.source])
    }
    func burstSelectedCount(_ group: BurstGroup) -> Int { fallbackBurstInfo(group).selectedCount }
    var selectedBurstGroups: [BurstGroup] { plan.selectedBurstGroups }
    func burstBlockingReason(_ group: BurstGroup) -> String? { fallbackBurstInfo(group).blockingReason }
    private func rebuildBurstGroups() {
        do {
            let rows = items.filter { $0.row.burst != nil }
            guard !rows.isEmpty else { burstGroups = []; settings.burstChoices = settings.burstChoices.map { _ in [:] }; return }
            let result = try RustCore.engine(["mode":"burst-plan","scan_rows":rows.map { RustCore.rowJSON($0.row) }])
            let data = try JSONSerialization.data(withJSONObject:result["groups"] ?? [])
            burstGroups = try JSONDecoder().decode([BurstGroup].self,from:data)
            if settings.burstChoices != nil,
               let pruned = try? RustCore.workspace(["op": "burst-choices-prune", "burst_groups": burstGroups.map(burstGroupJSON), "burst_choices": burstChoiceJSON(settings.burstChoices)]),
               let rawChoices = pruned["burst_choices"] as? [String: [String: Any]] {
                settings.burstChoices = rawChoices.compactMapValues { r in
                    guard let sig = r["signature"] as? String else { return nil }
                    return BurstChoice(signature: sig, representative: r["representative"] as? String, independent: r["independent"] as? Bool ?? false)
                }
            }
        } catch { burstGroups = []; notice = error.localizedDescription }
    }

    // MARK: - Selection & Cover Capabilities

    func selectQueueScope(_ scope: PhotoQueueScope) {
        if scope != queueScope { followsConversionResults = false }
        queueScope = scope
    }

    var inspectCoverCandidates: (URL, @escaping (Bool) -> Void) -> Void = { source, completion in
        WorkspaceModel.candidateQueue.async {
            let value = try? RustCore.engine(["mode":"preview-cover","input":source.path,"direction":"to-apple"])
            let available = !(value?["candidates"] as? [[String:Any]] ?? []).isEmpty
            DispatchQueue.main.async { completion(available) }
        }
    }
    func hasCoverCandidates(_ item: PhotoQueueItem) -> Bool {
        guard settings.direction == .toApple, !item.requiresManualFrame,
              let version = item.row.version else { return false }
        if let scanned = item.row.hasCoverCandidates { return scanned }
        return availableCoverCandidateVersions[item.id] == version
    }
    func requestCoverCandidates(_ item: PhotoQueueItem) {
        guard !isPreview, settings.direction == .toApple, item.isMotion, !item.requiresManualFrame,
              let version = item.row.version else { return }
        // Shared scan rows already compute cover-candidate availability in Rust;
        // skip per-cell `preview-cover` file reads during scrolling.
        if item.row.hasCoverCandidates != nil { return }
        if candidateCapabilityCache[item.id]?.version == version { return }
        guard SourceVersion.read(item.source) == version else { return }
        let request = UUID()
        candidateCapabilityCache[item.id] = CandidateCapability(version:version,request:request,available:nil)
        inspectCoverCandidates(item.source) { [weak self] available in
            guard let self = self, self.settings.direction == .toApple,
                  self.candidateCapabilityCache[item.id]?.request == request,
                  SourceVersion.read(item.source) == version,
                  self.items.contains(where:{ $0.id == item.id && $0.row.version == version }) else { return }
            self.candidateCapabilityCache[item.id]?.available = available
            if available {
                if self.availableCoverCandidateVersions[item.id] != version {
                    self.availableCoverCandidateVersions[item.id] = version
                }
            } else if self.availableCoverCandidateVersions[item.id] != nil {
                self.availableCoverCandidateVersions[item.id] = nil
            }
        }
    }
    private func clearCandidateCapabilities() {
        candidateCapabilityCache = [:]
        if !availableCoverCandidateVersions.isEmpty { availableCoverCandidateVersions = [:] }
    }

    private func updateSessionSelection(_ payload: [String: Any]) -> [String] {
        var request = payload
        request["op"] = "selection-transition"
        guard let reply = try? workspaceSession.call(request, annotateMessages: false),
              let explicit = reply["has_explicit_selection"] as? Bool,
              let removed = reply["removed_ids"] as? [String],
              let added = reply["added_ids"] as? [String] else { return [] }
        for id in removed { selectionVersions[id] = nil }
        if !removed.isEmpty { selectedIDs.subtract(removed) }
        if !added.isEmpty { selectedIDs.formUnion(added) }
        if hasExplicitSelection != explicit { hasExplicitSelection = explicit }
        return added
    }

    private func applySelectionTransition(_ payload: [String: Any], preferDiskVersion: Set<String> = [], readDiskForAllAdded: Bool = false) {
        guard !isBusy, !sharing else { return }
        let added = updateSessionSelection(payload)
        guard !added.isEmpty else { return }
        let itemByID = readDiskForAllAdded ? [:] : Dictionary(items.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        for id in added {
            selectionVersions[id] = (readDiskForAllAdded || preferDiskVersion.contains(id))
                ? SourceVersion.read(URL(fileURLWithPath: id))
                : (itemByID[id]?.row.version ?? SourceVersion.read(URL(fileURLWithPath: id)))
        }
    }

    func toggleSelection(_ item: PhotoQueueItem) { applySelectionTransition(["action": "toggle", "id": item.id], readDiskForAllAdded: true) }
    func setExplicitSelection(_ ids: Set<String>) { applySelectionTransition(["action": "set_explicit", "valid_ids": items.map(\.id), "ids": Array(ids)], readDiskForAllAdded: true) }
    var canSelectAllPhotos: Bool { [.importPhotos,.conversion].contains(workspaceStep) && !isBusy && !sharing && !visibleMigrationItems(in:.all).isEmpty }
    func selectAllVisiblePhotos() {
        guard canSelectAllPhotos else { return }
        applySelectionTransition(["action": "select_all_visible", "valid_ids": items.map(\.id), "visible_ids": visibleMigrationItems(in: .all).map(\.id)], readDiskForAllAdded: true)
    }
    func clearSelection() { applySelectionTransition(["action": "clear"]) }

    func confirmManualMidpoint(_ item: PhotoQueueItem) {
        guard !isBusy, !sharing, !item.requiresManualFrame, category(item) == .manual,
              let version = SourceVersion.read(item.source), item.row.version == nil || item.row.version == version else { return }
        manualVersions[item.id] = version
        updateSettings { $0.manualMidpoints = ($0.manualMidpoints ?? [:]).merging([item.id:true],uniquingKeysWith:{ _,new in new }) }
    }
    func confirmManualFrame(_ choice: ManualCoverChoice, for item: PhotoQueueItem) {
        func checkAllowed(_ version: SourceVersion?) -> [String: Any]? {
            let vm = !isBusy && !sharing && version != nil && version == item.row.version && items.contains(where: { $0.id == item.id && $0.row.version == version })
            return try? RustCore.workspace(["op": "settings-transition", "action": "confirm_manual_frame", "direction": settings.direction.rawValue,
                "requires_manual_frame": item.requiresManualFrame, "track_index": choice.track_index, "frame_index": choice.frame_index,
                "version_matches": vm, "signature_matches": version.map { choice.source_version == $0.manualSignature } ?? false])
        }
        let version = SourceVersion.read(item.source)
        guard let initial = checkAllowed(version), initial["allowed"] as? Bool == true, let validVersion = version else {
            notice = (checkAllowed(version)?["notice"] as? String) ?? "来源发生变化，请重新扫描并选帧"; return
        }
        let request = UUID(); manualFrameRequest = request; let source = item.source
        Self.manualHashQueue.async { [weak self] in
            let hash = try? NativeBatch.hashFile(source)
            DispatchQueue.main.async {
                guard let self = self, self.manualFrameRequest == request else { return }
                self.manualFrameRequest = nil
                let currentVersion = SourceVersion.read(item.source), recheck = checkAllowed(currentVersion)
                guard hash == choice.source_sha256, currentVersion == validVersion, recheck?["allowed"] as? Bool == true else {
                    self.notice = (recheck?["notice"] as? String) ?? "来源发生变化，请重新扫描并选帧"; return
                }
                self.manualVersions[item.id] = validVersion
                self.updateSettings {
                    $0.manualCovers = ($0.manualCovers ?? [:]).merging([item.id:choice],uniquingKeysWith:{ _,new in new })
                    if recheck?["clear_cover_selection"] as? Bool == true { $0.coverSelections?[item.id] = nil }
                    if recheck?["clear_manual_midpoint"] as? Bool == true { $0.manualMidpoints?[item.id] = nil }
                    if let track = recheck?["track"] as? String { $0.track = CoreConversionSettings.choice(track) }
                    if let mode = recheck?["export_mode"] as? String { $0.exportMode = CoreConversionSettings.choice(mode) }
                }
            }
        }
    }

    // MARK: - Progress, Settings & Status

    var status: String { get { progressState.status } set { progressState.updateImmediate(status: newValue) } }
    var currentFile: String { get { progressState.currentFile } set { progressState.updateImmediate(currentFile: newValue) } }
    var progress: Double? { get { progressState.progress } set { progressState.updateImmediate(progress: .some(newValue)) } }
    var isBusy: Bool { phase.isBusy }
    var manualDecisionPending: Bool { migrationReviewPresented || reviewedMigration != nil }
    var outputIsChosen: Bool { settings.destination != .ask && settings.outputConfirmed == true && (settings.destination.usesCache || output != nil) }
    func selectDeliveryMode(_ value: OutputDestination) {
        guard !isBusy, !sharing, let reply = try? RustCore.workspace(["op": "settings-transition", "action": "select_delivery_mode",
            "direction": settings.direction.rawValue, "value": value.rawValue, "current_destination": settings.destination.rawValue,
            "current_output_confirmed": settings.outputConfirmed == true, "destinations": settings.destinations.map(\.rawValue)]),
              reply["allowed"] as? Bool == true else { return }
        let confirmed = reply["output_confirmed"] as? Bool ?? false
        updateSettings { $0.destination = value; $0.outputConfirmed = confirmed }
    }
    var canSwitchDirection: Bool { !sharing && (!isBusy || phase == .scanning || phase == .projecting) }
    var canAppendSources: Bool { !sharing && !isPreview && (!isBusy || inspectionActive && [.scanning,.projecting,.stopping].contains(phase)) }
    var canRescan: Bool { !isBusy && !sharing && !sources.isEmpty && !isPreview }
    var outputToOpen: URL? { settings.destination.usesCache ? recentOutput : output }
    var canOpenOutput: Bool { guard !isPreview, let url = outputToOpen else { return false }; return (try? url.resourceValues(forKeys: [.isDirectoryKey]).isDirectory) == true }
    var outputOpenHelp: String { canOpenOutput ? "打开输出文件夹" : "输出文件夹尚未创建，转换后可打开" }
    var canStop: Bool { isBusy && phase != .stopping && !isPreview }
    var selectedItem: PhotoQueueItem? { items.first { $0.id == selection } }
    var motionCount: Int { plan.motionCount }
    func category(_ item: PhotoQueueItem) -> PhotoState {
        if let cached = plan.byID[item.id], cached.item.sameQueueFacts(item) { return cached.category }
        return item.category(settings:settings)
    }
    func displayState(_ item: PhotoQueueItem) -> PhotoState {
        if let cached = plan.byID[item.id], cached.item.sameQueueFacts(item) { return cached.displayState }
        let cat = category(item); return cat == .converted && item.state == .copied ? .copied : cat
    }
    var issueCount: Int { plan.issueCount }

    func selectCover(_ index: Int?, for source: URL, expectedVersion: SourceVersion? = nil) {
        guard expectedVersion == nil || SourceVersion.read(source) == expectedVersion else { notice = "来源发生变化，请重新扫描并选择封面"; return }
        guard !isBusy, !sharing else { return }
        var req: [String: Any] = ["op": "settings-transition", "action": "select_cover", "direction": settings.direction.rawValue]
        if let index = index { req["index"] = index }
        guard let reply = try? RustCore.workspace(req), reply["allowed"] as? Bool == true else { return }
        let key = NativeBatch.normalized(source).path
        coverVersions[key] = index == nil ? nil : SourceVersion.read(source)
        let setPrimary = reply["set_track_primary"] as? Bool == true
        updateSettings {
            var choices = $0.coverSelections ?? [:]; choices[key] = index
            $0.coverSelections = choices.isEmpty ? nil : choices
            if setPrimary { $0.track = .primary }
        }
    }

    func updateSettings(_ change: (inout ConversionSettings) -> Void) {
        guard canSwitchDirection else { return }
        notice = nil; var next = settings; change(&next)
        guard let reply = try? RustCore.workspace(["op": "settings-transition", "action": "update",
            "previous_direction": settings.direction.rawValue, "next_direction": next.direction.rawValue, "is_busy": isBusy,
            "has_saved_output_choice": outputChoices[next.direction] != nil, "photo_time_was_on": settings.photoTimeRepair == true,
            "photo_time_is_on": next.photoTimeRepair == true, "has_photo_time_reference": next.photoTimeReference != nil]),
              reply["allowed"] as? Bool == true else { return }
        let directionChanged = reply["direction_changed"] as? Bool == true
        if directionChanged {
            clearCandidateCapabilities()
            unconvertedExport = .none; unconvertedOutput = nil; reviewedMigration = nil
            outputChoices[settings.direction] = OutputChoice(destination:settings.destination,confirmed:settings.outputConfirmed,folder:output,albumID:settings.albumID,albumTitle:settings.albumTitle)
            if reply["restore_saved_output"] as? Bool == true, let saved = outputChoices[next.direction] {
                next.destination = saved.destination; next.outputConfirmed = saved.confirmed
                next.albumID = saved.albumID; next.albumTitle = saved.albumTitle; output = saved.folder
            } else {
                next.destination = CoreConversionSettings.choice(reply["default_destination"] as? String ?? "folder"); next.outputConfirmed = false
            }
        }
        if reply["init_photo_time_reference"] as? Bool == true {
            next.photoTimeReference = Date().timeIntervalSince1970; next.photoTimeZone = TimeZone.current.identifier
        }
        next.normalize()
        let changed = next.options.json as NSDictionary != settings.options.json as NSDictionary || next.coverSelections != settings.coverSelections || next.manualMidpoints != settings.manualMidpoints || next.manualCovers != settings.manualCovers || next.burstChoices != settings.burstChoices
        settings = next
        if changed { report = nil; clearItemResults() }
        if directionChanged && !sources.isEmpty && !isPreview { token.cancel(); refresh(projection:true,preservingResults:false) }
    }

    // MARK: - Sources & Output Management

    func chooseSources(_ urls: [URL], label: String? = nil, defaultOutput: URL? = nil) {
        guard !isBusy, !sharing, !isPreview, let first = urls.first else { return }
        sources = Array(Set(urls.filter { $0.isFileURL }.map { NativeBatch.normalized($0) })).sorted { $0.path < $1.path }
        guard !sources.isEmpty else { return }
        sourceLabel = label ?? (sources.count == 1 ? sources[0].lastPathComponent : "\(sources.count) 个文件／文件夹")
        let base = NativeBatch.root(NativeBatch.normalized(first))
        output = defaultOutput ?? base.deletingLastPathComponent().appendingPathComponent(base.lastPathComponent + (settings.direction.exportsAndroid ? " Motion Photos" : " Live Photos"))
        resultFlushWorkItem?.cancel(); resultFlushWorkItem = nil; pendingResultUpdates.removeAll(keepingCapacity: true)
        items = []; resultScopeIDs = nil; burstGroups = []; burstReviewPresented = false; settings.burstChoices = nil
        selection = nil; report = nil; sourceOrigins = [:]; settings.coverSelections = nil
        clearCandidateCapabilities(); coverVersions = [:]; manualVersions = [:]; settings.manualMidpoints = nil; settings.manualCovers = nil; clearSelection()
        rescan()
    }

    func appendSources(_ urls: [URL], label: String? = nil, defaultOutput: URL? = nil, origins: [String: LibraryOrigin] = [:]) {
        guard canAppendSources else { return }
        func identity(_ o: LibraryOrigin) -> String { "\(o.assetID)|\(o.version)|\(o.edited)" }
        var req: [String: Any] = ["op": "append-sources", "existing_sources": sources.map(\.path),
            "existing_origin_identities": sourceOrigins.values.map(identity),
            "incoming_paths": urls.filter { $0.isFileURL }.map { NativeBatch.normalized($0).path },
            "incoming_origin_identities": origins.mapValues(identity), "direction": settings.direction.rawValue]
        if let label = label { req["label"] = label }
        guard let reply = try? RustCore.workspace(req) else { return }
        if reply["status"] as? String == "unchanged" {
            if let message = reply["message"] as? String { notice = message; status = message }; return
        }
        guard reply["status"] as? String == "changed" else { return }
        let merged = (reply["merged"] as? [String] ?? []).map { URL(fileURLWithPath: $0) }
        guard !merged.isEmpty else { return }
        if let output = output, settings.outputConfirmed == true, !settings.destination.usesCache {
            do { try CoreInputSelection.validateOutput(sources: merged, output: output) }
            catch { errorMessage = error.localizedDescription; return }
        }
        let accepted = Set(reply["accepted"] as? [String] ?? [])
        resultScopeIDs = nil; sources = merged
        sourceOrigins.merge(origins.filter { accepted.contains($0.key) }, uniquingKeysWith: { _, new in new })
        sourceLabel = reply["source_label"] as? String ?? sourceLabel
        if output == nil, let first = merged.first {
            let base = NativeBatch.root(first)
            output = defaultOutput ?? base.deletingLastPathComponent().appendingPathComponent(base.lastPathComponent + (reply["default_output_suffix"] as? String ?? " Live Photos"))
        }
        shareReady = false; deliverySummary = ""; token.cancel()
        refresh(projection: false, preservingResults: true)
    }

    func clearSources() {
        guard !isBusy, !sharing else { return }
        operation = UUID(); token.cancel(); service.clearInspections()
        migrationSource = nil; migrationSearch = ""; migrationFeatureFilters = []; reviewedMigration = nil
        resultFlushWorkItem?.cancel(); resultFlushWorkItem = nil; pendingResultUpdates.removeAll(keepingCapacity: true)
        sources = []; items = []; burstGroups = []; burstReviewPresented = false; settings.burstChoices = nil
        resultScopeIDs = nil; selection = nil; rowIndices = [:]; sourceOrigins = [:]; scanComplete = false
        sourceLabel = "尚未选择原片"; settings.coverSelections = nil
        clearCandidateCapabilities(); coverVersions = [:]; manualVersions = [:]; settings.manualMidpoints = nil; settings.manualCovers = nil; clearSelection()
        phase = .idle; status = "选择照片或文件夹，开始转换"; report = nil; errorMessage = nil; notice = nil; currentFile = ""; progress = nil
        deliverySummary = ""; librarySummary = ""; shareReady = false; detailExpanded = false
        unconvertedExport = .none; unconvertedOutput = nil; noticeAfterScan = nil
    }

    func setOutput(_ url: URL) {
        guard !isBusy, !sharing, !isPreview else { return }
        do {
            let destination = NativeBatch.normalized(url)
            try CoreInputSelection.validateOutput(sources: sources, output: destination)
            guard (try? destination.resourceValues(forKeys: [.isDirectoryKey]).isDirectory) == true else { throw Failure("请选择一个输出文件夹") }
            if output != destination { report = nil; clearItemResults() }
            output = destination; notice = nil
            if settings.direction == .toApple && settings.destination == .ask { settings.destination = .folder }
            settings.outputConfirmed = true
        } catch { errorMessage = error.localizedDescription }
    }

    func confirmOutput(destination: OutputDestination, folder: URL?, albumID: String?, albumTitle: String?) {
        guard !isBusy, !sharing, let reply = try? RustCore.workspace(["op": "settings-transition", "action": "confirm_output",
            "direction": settings.direction.rawValue, "destination": destination.rawValue, "export_mode": settings.exportMode.rawValue,
            "has_folder": folder != nil, "album_title": albumTitle ?? ""]), reply["allowed"] as? Bool == true else { return }
        if reply["needs_folder_validation"] as? Bool == true, let folder = folder {
            do {
                try CoreInputSelection.validateOutput(sources: sources, output: folder)
                guard try folder.resourceValues(forKeys: [.isDirectoryKey]).isDirectory == true else { throw Failure("请选择一个输出文件夹") }
            } catch { errorMessage = error.localizedDescription; return }
        }
        updateSettings { $0.destination = destination; $0.outputConfirmed = true; if let albumTitle = albumTitle { $0.albumTitle = albumTitle; $0.albumID = albumID } }
        if let folder = folder { output = NativeBatch.normalized(folder) }
    }

    // MARK: - Scan, Conversion & Delivery Glue

    @discardableResult private func begin(_ phase: TaskPhase, message: String) -> UUID {
        operation = UUID(); token = StopToken()
        self.phase = phase; status = message; currentFile = ""; progress = nil; errorMessage = nil; notice = nil
        return operation
    }

    func rescan(preservingResults: Bool = false) { guard canRescan else { return }; refresh(projection:false,preservingResults:preservingResults) }
    private func invalidateCoverSelections(_ sources:Set<String>) {
        if !sources.isEmpty { _ = updateSessionSelection(["action": "remove", "ids": Array(sources)]) }
        for source in sources {
            candidateCapabilityCache[source] = nil
            if availableCoverCandidateVersions[source] != nil { availableCoverCandidateVersions[source] = nil }
            coverVersions.removeValue(forKey:source); manualVersions[source] = nil
            settings.manualMidpoints?[source] = nil; settings.manualCovers?[source] = nil
            selectionVersions[source] = nil
        }
        guard var choices = settings.coverSelections else { return }
        let count = choices.count
        for source in sources { choices.removeValue(forKey:source) }
        if choices.count != count { settings.coverSelections = choices.isEmpty ? nil : choices }
    }
    private func refresh(projection:Bool, preservingResults:Bool) {
        let versions = Dictionary(items.compactMap { item in item.row.version.map { (item.id,$0) } },uniquingKeysWith:{ first,_ in first }).merging(coverVersions,uniquingKeysWith:{ _,cover in cover }).merging(manualVersions,uniquingKeysWith:{ _,new in new }).merging(selectionVersions,uniquingKeysWith:{ _,new in new })
        func changedSources(_ rows:[ScanRow]) -> Set<String> {
            Set(rows.compactMap { row in guard let previous = versions[row.source.path], previous != row.version else { return nil }; return row.source.path })
        }
        let retained = preservingResults ? Dictionary(items.map { ($0.id,$0) },uniquingKeysWith:{ first,_ in first }) : [:]
        func queueItems(_ rows: [ScanRow]) -> [PhotoQueueItem] {
            guard !rows.isEmpty else { return [] }
            self.queueStateEvalCount &+= rows.count
            return PhotoQueueItem.make(rows.map { (row: $0, allowsStaticHDR: sourceOrigins[$0.source.path] == nil && ($0.hdr != "OPPO UHDR（实验）" || settings.direction == .toApple)) }).map { made in
                var item = made
                if let old = retained[item.id], old.row.version != nil, old.row.version == item.row.version {
                    item.resultState = old.resultState; item.resultDetail = old.resultDetail
                    item.originalDelivery = old.originalDelivery; item.originalExportState = old.originalExportState; item.originalExportOutput = old.originalExportOutput
                }
                return item
            }
        }
        let phase: TaskPhase = projection ? .projecting : .scanning
        let id = begin(phase, message: projection ? "正在切换转换方向…" : "正在检查照片…"), currentToken = token
        report = nil; scanComplete = false; inspectionActive = true; rowIndices = [:]
        if !preservingResults { items = [] }
        var streamed = Dictionary(items.map { ($0.id,$0) },uniquingKeysWith:{ first,_ in first })
        var streamedOrder = items.map(\.id)
        var flushedStreamedCount = items.count
        var streamedExistingDirty = false
        func merge(_ rows:[ScanRow]) {
            for item in queueItems(rows) {
                if streamed.updateValue(item, forKey: item.id) == nil {
                    streamedOrder.append(item.id)
                } else {
                    streamedExistingDirty = true
                }
            }
        }
        func sortedRows() -> [PhotoQueueItem] {
            return streamed.values.sorted { $0.relative.localizedStandardCompare($1.relative) == .orderedAscending }
        }
        func appendToItems(_ added: [PhotoQueueItem]) {
            guard !added.isEmpty else { return }
            if self.syncedItemsRevision == self.itemsRevision,
               (try? self.workspaceSession.call(["op": "append_items", "items": added.map(self.itemPayload)], annotateMessages: false)) != nil {
                self.suppressItemsRevision = true
                self.items.append(contentsOf: added)
                self.suppressItemsRevision = false
            } else {
                self.items.append(contentsOf: added)
            }
        }
        var lastQueueUpdate: TimeInterval?
        let inspect = projection ? service.project : service.scan
        inspect(sources,settings.direction,currentToken, { [weak self] rows in
            guard let self = self, self.operation == id, self.phase == phase else { return }
            self.invalidateCoverSelections(changedSources(rows))
            merge(rows)
            let now = ProcessInfo.processInfo.systemUptime
            if lastQueueUpdate.map({ now - $0 >= 0.15 }) ?? true {
                if !streamedExistingDirty && streamedOrder.count > flushedStreamedCount {
                    let added = streamedOrder[flushedStreamedCount...].compactMap { streamed[$0] }
                    flushedStreamedCount = streamedOrder.count
                    appendToItems(added)
                } else if streamedExistingDirty {
                    self.items = streamedOrder.compactMap { streamed[$0] }
                    flushedStreamedCount = streamedOrder.count
                    streamedExistingDirty = false
                }
                lastQueueUpdate = now
            }
        }, { [weak self] index, total in
            guard let self = self, self.operation == id, self.phase == phase else { return }
            let text = projection ? "正在检查来源变化 \(index) / \(total)" : "正在检查 \(index) / \(total)"
            let value: Double? = total > 0 ? Double(index) / Double(total) : nil
            if total > 0 && index >= total { self.progressState.updateImmediate(status: text, progress: .some(value)) }
            else { self.progressState.updateThrottled(status: text, progress: .some(value)) }
        }, { [weak self] result in
            guard let self = self, self.operation == id else { return }
            self.inspectionActive = false
            switch result {
            case .success(let rows):
                self.invalidateCoverSelections(changedSources(rows))
                if !currentToken.isCancelled { self.invalidateCoverSelections(Set(versions.keys).subtracting(rows.map { $0.source.path })) }
                self.scanComplete = !currentToken.isCancelled
                if currentToken.isCancelled {
                    merge(rows)
                    self.items = sortedRows().filter { $0.row.version == nil || SourceVersion.read($0.source) == $0.row.version }
                } else {
                    // Reuse already-constructed `streamed` items instead of discarding
                    // them and re-running `queue-state` over the full scan result.
                    var resolved = [PhotoQueueItem?](repeating: nil, count: rows.count)
                    var uncachedIndices: [Int] = []
                    var uncachedRows: [ScanRow] = []
                    for (idx, row) in rows.enumerated() {
                        if let existing = streamed[row.source.path],
                           existing.row.version == row.version,
                           existing.relative == row.relative,
                           existing.isMotion == row.isMotion,
                           existing.hdr == row.hdr,
                           existing.cover == row.cover,
                           existing.scanDetail == row.detail {
                            resolved[idx] = existing
                        } else {
                            uncachedIndices.append(idx)
                            uncachedRows.append(row)
                        }
                    }
                    if !uncachedRows.isEmpty {
                        for (idx, made) in zip(uncachedIndices, queueItems(uncachedRows)) {
                            resolved[idx] = made
                        }
                    }
                    let finalItems = resolved.compactMap { $0 }
                    let prefixMatches = finalItems.count >= self.items.count && zip(self.items, finalItems.prefix(self.items.count)).allSatisfy {
                        $0.id == $1.id && $0.row.version == $1.row.version && $0.relative == $1.relative
                    }
                    if !streamedExistingDirty && prefixMatches {
                        if finalItems.count > self.items.count {
                            appendToItems(Array(finalItems.dropFirst(self.items.count)))
                        }
                    } else {
                        self.items = finalItems
                    }
                }
                self.rebuildBurstGroups()
                let valid = Set(self.items.map(\.id))
                let removedSelection = self.selectedIDs.subtracting(valid)
                if !removedSelection.isEmpty {
                    _ = self.updateSessionSelection(["action": "remove", "ids": Array(removedSelection)])
                }
                self.invalidateCoverSelections(Set(self.manualVersions.keys).union(self.coverVersions.keys).union(self.selectionVersions.keys).subtracting(valid))
                self.rowIndices = Dictionary(self.items.enumerated().map { ($0.element.relative, $0.offset) }, uniquingKeysWith: { first, _ in first })
                if !self.items.contains(where: { $0.id == self.selection }) { self.selection = nil }
                self.phase = currentToken.isCancelled ? .stopped : .ready
                self.status = currentToken.isCancelled ? "扫描已停止，可重新扫描" : self.motionCount > 0 ? "已就绪 · \(self.motionCount) 张可转换" : "没有可转换的动态照片或静态 HDR"
                self.progress = nil
                if let message = self.noticeAfterScan { self.noticeAfterScan = nil; self.notice = message }
            case .failure(let error): self.noticeAfterScan = nil; self.fail(error, cancelled: currentToken.isCancelled)
            }
        })
    }

    func recoverFromUnstartedReview() {
        guard !isBusy, !sharing, workspaceStep == .results else { return }
        let changed = items.contains { item in item.row.version.map { SourceVersion.read(item.source) != $0 } ?? false }
        var req: [String: Any] = ["op": "recover-review", "has_error": errorMessage != nil, "sources_changed": changed,
            "can_rescan": canRescan, "can_review_migration": canReviewMigration, "migration_target_confirmed": migrationTargetConfirmed]
        if let n = notice { req["notice"] = n }
        guard let reply = try? RustCore.workspace(req), let message = reply["message"] as? String else { return }
        resultScopeIDs = nil; workspaceStep = WorkspaceStep.fromCore(reply["next_step"] as? String ?? "direction")
        if reply["action"] as? String == "rescan" { noticeAfterScan = message; rescan(preservingResults: true) } else { notice = message }
    }

    private func launchConversion(outputOverride: URL?, following: Bool, targetIDs: Set<String>) {
        guard !isBusy, !isPreview else { return }
        guard let output = outputOverride ?? output else { notice = "请先选择输出位置"; return }
        let targets = items.filter { targetIDs.contains($0.id) && isMigrationReady($0) && category($0) != .manual }
        let versions = coverVersions.merging(manualVersions,uniquingKeysWith:{ _,new in new }).merging(selectionVersions,uniquingKeysWith:{ _,new in new })
        let changed = Set(versions.compactMap { SourceVersion.read(URL(fileURLWithPath:$0.key)) != $0.value ? $0.key : nil }).union(items.compactMap { item in
            guard let version = item.row.version, SourceVersion.read(item.source) != version else { return nil }; return item.id
        })
        invalidateCoverSelections(changed)
        if let v = try? RustCore.workspace(["op": "launch-validate", "target_ids": targets.map(\.id), "changed_ids": Array(changed)]), v["allowed"] as? Bool != true {
            notice = v["notice"] as? String; return
        }
        do { try CoreInputSelection.validateOutput(sources: sources, output: output) } catch { errorMessage = error.localizedDescription; return }
        followsConversionResults = following
        let capturedSettings: ConversionSettings
        do { capturedSettings = try CoreBatchOutcome.jobSettings(settings, targets: targets.map { (motion: $0.isMotion, burst: $0.row.burst != nil, manualMidpoint: settings.manualMidpoints?[$0.id] == true) }) }
        catch { errorMessage = error.localizedDescription; return }
        let itemIndices = Dictionary(items.enumerated().map { ($0.element.id,$0.offset) },uniquingKeysWith:{ first,_ in first })
        let targetSet = Set(targets.map(\.id))
        if let base = try? CoreInputSelection.selection(targets.map(\.source)).base {
            rowIndices = Dictionary(targets.compactMap { item in
                guard let index = itemIndices[item.id], let relative = try? NativeBatch.relative(item.source,root:base) else { return nil }
                return (relative,index)
            },uniquingKeysWith:{ first,_ in first })
        }
        let destination: URL
        do { destination = try prepareConversion(capturedSettings,output) } catch { errorMessage = error.localizedDescription; return }
        var options = capturedSettings.options
        options.folderExport = !capturedSettings.destination.usesCache
        options.photoTimeOriginalNames = sourceOrigins.mapValues { $0.filename }; options.burstPlans = burstGroups
        for group in burstGroups { options.burstChoices[group.id] = burstChoice(group) }
        let job = ConversionJob(sources: targets.map(\.source), output: destination, options: options, scanRows: targets.map(\.row))
        if resultScopeIDs == nil { resultScopeIDs = Set(targets.map(\.id)) }
        let id = begin(.converting, message: "正在准备转换…"), currentToken = token
        let staticCount = items.filter { $0.state == .static }.count
        let targetIndices = items.indices.filter { targetSet.contains(items[$0].id) }
        report = nil; progress = 0
        clearItemResults(indices: targetIndices)
        service.run(job: job, token: currentToken, existingOutput: { [weak self] source, target, reply in
            guard let self = self, self.operation == id, !currentToken.isCancelled else { reply(.cancel); return }
            self.flushPendingResultUpdates()
            self.phase = .awaitingDecision; self.status = "等待处理已有输出"
            self.presentExistingOutput(source, target) { [weak self] decision in
                if let self = self, self.operation == id, self.phase == .awaitingDecision { self.phase = .converting; self.status = "正在转换…" }
                reply(currentToken.isCancelled ? .cancel : decision)
            }
        }, progress: { [weak self] update in
            guard let self = self, self.operation == id else { return }
            let value = Double(update.index) / Double(max(update.total, 1)), isTerminal = update.total > 0 && update.index >= update.total
            if self.phase != .stopping && self.phase != .awaitingDecision {
                let text = "处理 \(update.index) / \(update.total)；\(staticCount) 张静态已跳过"
                if isTerminal { self.progressState.updateImmediate(status: text, currentFile: update.relative, progress: .some(value)) }
                else { self.progressState.updateThrottled(status: text, currentFile: update.relative, progress: .some(value)) }
            } else if isTerminal { self.progressState.updateImmediate(progress: .some(value)) }
            else { self.progressState.updateThrottled(progress: .some(value)) }
            if let index = self.rowIndices[update.relative], self.items.indices.contains(index) {
                self.enqueueResultUpdate(index: index, state: PhotoState(rawValue: update.status) ?? .failed, detail: update.detail, immediate: isTerminal)
            }
        }, completion: { [weak self] result in
            guard let self = self, self.operation == id else { return }
            self.flushPendingResultUpdates()
            self.cancelPlatformActivity(); self.currentFile = ""; self.progress = nil
            switch result {
            case .success(let outcome):
                let report = ConversionReport(outcome); self.report = report
                let copied = Set(report.entries.filter { $0.state == .copied }.flatMap { entry in
                    [entry.source, NativeBatch.normalized(URL(fileURLWithPath: entry.source)).path]
                })
                var copiedDelta: [[String: Any]] = []
                self.suppressItemsRevision = true
                for index in self.items.indices where copied.contains(self.items[index].id) || copied.contains(NativeBatch.normalized(self.items[index].source).path) {
                    self.items[index].resultState = .copied
                    copiedDelta.append(["index": index, "result_state": PhotoState.copied.rawValue])
                }
                self.suppressItemsRevision = false
                if self.syncedItemsRevision == self.itemsRevision && !copiedDelta.isEmpty {
                    _ = try? self.workspaceSession.call(["op": "update_item_results", "updates": copiedDelta], annotateMessages: false)
                }
                self.phase = outcome.cancelled ? .stopped : .completed; self.status = report.status
                if !outcome.cancelled && !currentToken.isCancelled && self.followsConversionResults { self.queueScope = .completed }
                self.followsConversionResults = false; self.onConversionFinished(outcome, capturedSettings)
            case .failure(let error): self.fail(error, cancelled: currentToken.isCancelled)
            }
        })
    }

    func purgeTemporaryFiles() { service.purgeInspections() }
    func stop() { guard canStop else { return }; token.cancel(); flushPendingResultUpdates(); phase = .stopping; status = "正在停止，等待资源清理…"; cancelPlatformActivity() }
    // Serialize writes to the same destination while keeping manual inputs, choices
    // and results in this model. Only the child receives the monitored sources.
    func beginMonitoredBatch() -> WorkspaceModel? {
        guard !isBusy, !sharing, !isPreview, outputIsChosen, migrationTargetConfirmed else { return nil }
        let child = WorkspaceModel()
        child.settings = settings
        child.output = output
        child.migrationTargetConfirmed = true
        child.unconvertedExport = unconvertedExport
        child.unconvertedOutput = unconvertedOutput
        suspendedWorkspace = (phase, status)
        token = StopToken()
        phase = .library
        status = "正在处理图库变化…"
        return child
    }

    private var suspendedWorkspace: (TaskPhase, String)?
    func endMonitoredBatch() {
        guard let (previousPhase, previousStatus) = suspendedWorkspace else { return }
        suspendedWorkspace = nil
        phase = previousPhase
        status = previousStatus
    }

    func beginLibraryImport() -> UUID? {
        guard settings.direction != .androidToAndroid && settings.direction != .honorToGoogle, !isBusy, !sharing, !isPreview else { return nil }
        return begin(.library, message: "正在选择图库资源…")
    }
    func finishLibraryImport(id: UUID, urls: [URL], error: Error?, output: URL, direction: ConversionDirection = .toAndroid, appending: Bool = true, origins: [String: LibraryOrigin] = [:]) {
        guard operation == id else { return }
        let cancelled = token.isCancelled; phase = items.isEmpty ? .idle : .ready; progress = nil
        guard !cancelled else { phase = .stopped; status = "图库读取已停止"; return }
        if let error = error { fail(error, cancelled: false); return }
        guard !urls.isEmpty else { status = items.isEmpty ? "选择照片或文件夹，开始转换" : "已取消图库选择"; return }
        var next = settings; next.direction = direction; next.normalize(); settings = next
        if appending { appendSources(urls,label:"系统图库 · \(urls.count) 张",defaultOutput:output,origins:origins) }
        else { chooseSources(urls,label:"系统图库 · \(urls.count) 张",defaultOutput:output); sourceOrigins = origins }
    }
    func updateLibraryStatus(_ message: String) { guard phase == .library else { return }; status = message }
    func beginDelivery(_ message: String) -> StopToken {
        phase = .delivering; token = StopToken(); status = message; progress = nil; currentFile = ""; errorMessage = nil; notice = nil; return token
    }
    func deliveryProgress(_ message: String) { if phase == .delivering { progressState.updateThrottled(status: message) } }
    func finishDelivery(_ message: String, error: Error? = nil, deliveryFailures: Int = 0) {
        deliverySummary = message
        if let r = try? RustCore.workspace(["op": "finish-delivery", "cancelled": token.isCancelled, "failed_count": (report?.counts["failed", default: 0] ?? 0) + max(deliveryFailures,error == nil ? 0 : 1)]) {
            status = r["status"] as? String ?? ""; phase = (r["phase"] as? String).flatMap(TaskPhase.init(rawValue:)) ?? .completed
        }
        progress = nil; if let error = error { errorMessage = error.localizedDescription }
    }
    private func fail(_ error: Error, cancelled: Bool) {
        phase = cancelled ? .stopped : .failed; progress = nil; currentFile = ""
        status = cancelled ? "任务已停止" : "任务未完成"; if !cancelled { errorMessage = error.localizedDescription }
    }

    #if UI_DIAGNOSTICS
    func configurePreviewResults() {
        guard isPreview else { return }
        let states: [PhotoState] = [.converted,.copied,.failed]
        let files: [[String:Any]] = items.enumerated().map { index,item in
            let state = states[index % states.count]
            return ["source":item.id,"status":state.rawValue,"processing_kind":state == .copied ? "original-copy" : "conversion",
                    "detail":state == .failed ? "诊断样本：必要资源无法校验，未发布成片；原片保留。" : state == .copied ? "诊断样本：完整原资源已输出，未计为转换。" : "诊断样本：文件已生成并校验；相册交付单独记录。"]
        }
        resultScopeIDs = Set(items.map(\.id))
        report = ConversionReport(BatchOutcome(counts:["converted":files.filter{$0["status"] as? String == "converted"}.count,
            "copied":files.filter{$0["status"] as? String == "copied"}.count,"failed":files.filter{$0["status"] as? String == "failed"}.count],
            report:nil,reportData:["files":files],cancelled:false))
        phase = .completed; status = "诊断结果预览"
    }
    func configurePreviewTask(_ phase: TaskPhase, interactive: Bool) {
        guard isPreview else { return }
        self.phase = phase; progress = [.converting,.stopping].contains(phase) ? 0.375 : nil
        currentFile = phase == .converting ? "城市夜景_12.jpg" : ""
        switch phase {
        case .scanning: status = "正在识别照片…"
        case .converting: status = "已处理 12 / 32"
        case .stopping: status = "正在停止，等待资源清理…"
        case .stopped: status = "任务已停止"
        case .delivering: status = "正在保存转换结果…"
        case .failed: status = "任务未完成"; errorMessage = "示例错误：无法写入输出位置，可更改输出位置后重试。"
        case .completed: status = "转换完成"
        default: status = "正在准备照片…"
        }
        if interactive { isPreview = false }
    }
    func loadPreviewLocations() {
        sourceLabel = "旅行照片与家庭相册_用于验证长来源名称截断显示"
        output = URL(fileURLWithPath:"/转换结果/旅行照片与家庭相册_用于验证长输出文件夹名称")
    }
    func loadPreview(count: Int, progressPreview: Bool) {
        isPreview = true; migrationTargetConfirmed = count > 0
        items = (0..<count).map { index in
            let names = ["海边日落", "城市夜景", "山间清晨", "街角咖啡", "一张用于检查中文长文件名显示与截断方式的动态照片"]
            let row = ScanRow(source: URL(fileURLWithPath: "/示例照片/\(names[index % names.count])_\(index + 1).jpg"), relative: "示例_\(index + 1).jpg", isMotion: true,
                hdr: index % 3 == 0 ? "Ultra HDR" : "SDR", cover: "0.400000 秒", detail: "示例数据 · 原始图像与视频保持配对", manufacturer: ["Google", "小米", "三星"][index % 3])
            return PhotoQueueItem(row)
        }
        sources = count == 0 ? [] : [URL(fileURLWithPath: "/示例照片")]
        sourceLabel = count == 0 ? "尚未选择原片" : "示例照片 · \(count) 张"
        output = count == 0 ? nil : URL(fileURLWithPath: settings.direction.exportsAndroid ? "/转换结果/Motion Photos" : "/转换结果/Live Photos")
        phase = progressPreview ? .converting : count == 0 ? .idle : .ready
        status = progressPreview ? "已处理 12 / 32" : count == 0 ? "选择照片或文件夹，开始转换" : "已就绪 · \(count) 张可转换"
        progress = progressPreview ? 0.375 : nil; currentFile = progressPreview ? "城市夜景_12.jpg" : ""
    }
    #endif
}

// Presentation plans and migration aggregates are computed in Rust (`ms_workspace_call`).
extension WorkspaceModel {
    var canImportSources: Bool { migrationTargetConfirmed && canAppendSources }
    var canImportFromLibrary: Bool { migrationTargetConfirmed && migrationTarget.allowsPhotosLibraryImport }
    var importScopeDescription: String { migrationTarget.importScopeDescription }
    var migrationTarget: MigrationTargetPreset { MigrationTargetPreset.current(settings) }
    func selectMigrationTarget(_ target: MigrationTargetPreset) {
        guard canSwitchDirection else { return }
        migrationTargetConfirmed = true; reviewedMigration = nil
        updateSettings { $0.direction = target.direction; $0.vendor = target.vendor }
    }
    var isTimeOnlyWorkspace: Bool { plan.isTimeOnlyWorkspace }
    var canReviewMigration: Bool { plan.canReviewMigration }
    var migrationScopeItems: [PhotoQueueItem] { plan.migrationScopeItems }
    var migrationReadyItems: [PhotoQueueItem] { plan.migrationReadyItems }
    func isMigrationReady(_ item: PhotoQueueItem) -> Bool { plan.byID[item.id]?.isMigrationReady ?? false }
    var availableLive: Bool { plan.availableLive }
    var availableBurst: Bool { plan.availableBurst }
    var availableHonorEHDR: Bool { plan.availableHonorEHDR }
    var availableHDR: Bool { plan.availableHDR }
    var availableTime: Bool { plan.availableTime }
    var availableMetadataTime: Bool { plan.availableMetadataTime }
    func actionBlockingReason(_ item: PhotoQueueItem) -> String? {
        plan.byID[item.id]?.blockingReason
    }
    func previewRisk(_ item: PhotoQueueItem) -> Bool { plan.byID[item.id]?.previewRisk ?? false }
    func anticipatedStatus(_ item: PhotoQueueItem) -> String { plan.byID[item.id]?.anticipatedStatus ?? "本轮不转换" }
    func expectedResources(_ item: PhotoQueueItem) -> String { plan.byID[item.id]?.expectedResources ?? "不生成转换成片；原因见本次计划。" }
    func anticipatedTime(_ item: PhotoQueueItem) -> String? { plan.byID[item.id]?.anticipatedTime }
    var migrationUnconvertedItems: [PhotoQueueItem] { plan.migrationUnconvertedItems }
    func visibleMigrationItems(in scope: PhotoQueueScope) -> [PhotoQueueItem] { plan.visible[scope] ?? [] }
    var migrationFilterKey: String { migrationFeatureFilters.map(\.rawValue).sorted().joined(separator:",") + "|" + (migrationSource ?? "") + "|" + migrationSearch }
    var hiddenMigrationSelectionCount: Int { plan.hiddenSelectionCount }
    func migrationPlanSummary(_ item: PhotoQueueItem) -> String { plan.byID[item.id]?.planSummary ?? "" }
    var canApproveMigration: Bool { plan.canApproveMigration }
    var unconvertedNeedsFolder: Bool { plan.unconvertedNeedsFolder }
    func approveMigrationReview() {
        guard canApproveMigration else { return }
        let ready = migrationReadyItems, originals = unconvertedExport == .none ? [] : migrationUnconvertedItems, tracked = ready + originals
        resultScopeIDs = Set(tracked.map(\.id))
        suppressItemsRevision = true
        for index in items.indices where resultScopeIDs?.contains(items[index].id) == true {
            items[index].originalDelivery = nil; items[index].originalExportState = nil; items[index].originalExportOutput = nil
        }
        suppressItemsRevision = false
        let versions = Dictionary(tracked.compactMap { item in item.row.version.map { (item.id,$0) } },uniquingKeysWith:{ first,_ in first })
        reviewedMigration = MigrationReviewSnapshot(settings:settings,readyIDs:Set(ready.map(\.id)),originalRows:originals.map(\.row),
            choice:unconvertedExport,originalsOutput:unconvertedOutput,versions:versions,followsResults:queueScope == .ready)
        migrationReviewPresented = false
    }
    func validateReviewedMigration(_ review: MigrationReviewSnapshot) -> Bool {
        guard review.settings == settings, !isBusy, !sharing else { return false }
        let changed = Set(review.versions.compactMap { SourceVersion.read(URL(fileURLWithPath:$0.key)) == $0.value ? nil : $0.key })
        guard changed.isEmpty else { invalidateCoverSelections(changed); notice = "本轮来源发生变化，请重新检查迁移计划"; return false }
        return true
    }
    func startReviewedMigration(_ review: MigrationReviewSnapshot, outputOverride: URL?) {
        guard validateReviewedMigration(review), !review.readyIDs.isEmpty else { return }
        launchConversion(outputOverride:outputOverride,following:review.followsResults,targetIDs:review.readyIDs)
    }
    func setUnconvertedOutput(_ url: URL) {
        guard !isBusy, !sharing else { return }
        do { try CoreInputSelection.validateOutput(sources:sources,output:url); unconvertedOutput = NativeBatch.normalized(url) }
        catch { errorMessage = error.localizedDescription }
    }
    func recordOriginalExport(_ data: Data?) {
        guard let data = data, let report = try? JSONSerialization.jsonObject(with:data) as? [String:Any],
              let files = report["files"] as? [[String:Any]],
              let reply = try? RustCore.workspace(["op": "record-original-export", "files": files, "target": report["target"] ?? "folder"]),
              let updates = reply["updates"] as? [[String: Any]] else { return }
        for update in updates {
            let sources = Set(update["sources"] as? [String] ?? [])
            let delivery = update["original_delivery"] as? String
            let state = (update["original_export_state"] as? String).flatMap(PhotoState.init(rawValue:))
            let output = update["original_export_output"] as? String
            suppressItemsRevision = true
            for index in items.indices where sources.contains(items[index].id) {
                items[index].originalDelivery = delivery; items[index].originalExportState = state; items[index].originalExportOutput = output
            }
            suppressItemsRevision = false
        }
    }
    func awaitingExportDecision(_ waiting: Bool) {
        guard phase == .delivering || phase == .awaitingDecision else { return }
        phase = waiting ? .awaitingDecision : .delivering
        status = waiting ? "等待处理已有导出" : "正在导出完整文件…"
    }
}
