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

    /// The queue scope this item is listed under (one core call; WorkspaceModel.category
    /// answers from one call for the whole queue).
    func category(settings: ConversionSettings) -> PhotoState { Self.categories([self], settings: settings)[0] }
    static func categories(_ items: [PhotoQueueItem], settings: ConversionSettings) -> [PhotoState] {
        coreQueueStates(items.map { (row: $0.row, allowsStaticHDR: $0.allowsStaticHDR, resultState: $0.resultState) }, settings: settings).map(\.category)
    }

    init(_ row: ScanRow, allowsStaticHDR: Bool = true) {
        self.init(row, allowsStaticHDR: allowsStaticHDR, state: Self.coreQueueStates([(row: row, allowsStaticHDR: allowsStaticHDR, resultState: nil)], settings: ConversionSettings())[0])
    }
    private init(_ row: ScanRow, allowsStaticHDR: Bool, state: CoreQueueState) {
        self.allowsStaticHDR = allowsStaticHDR
        self.row = row
        source = row.source; relative = row.relative; isMotion = row.isMotion
        manufacturer = row.manufacturer; manufacturerDetail = row.manufacturerDetail
        hdr = row.hdr; cover = row.cover; scanDetail = row.detail
        initialState = state.initialState; isConvertible = state.isConvertible; isStaticHDR = state.isStaticHDR
    }
    /// Everything `category(settings:)` reads from the item itself.
    func sameQueueFacts(_ other: PhotoQueueItem) -> Bool {
        resultState == other.resultState && initialState == other.initialState && allowsStaticHDR == other.allowsStaticHDR &&
            isMotion == other.isMotion && cover == other.cover && (row.burst == nil) == (other.row.burst == nil) && source == other.source
    }
    /// Queue items for many rows from one core call.
    static func make(_ rows: [(row: ScanRow, allowsStaticHDR: Bool)]) -> [PhotoQueueItem] {
        let states = coreQueueStates(rows.map { (row: $0.row, allowsStaticHDR: $0.allowsStaticHDR, resultState: nil) }, settings: ConversionSettings())
        return zip(rows, states).map { PhotoQueueItem($0.0.row, allowsStaticHDR: $0.0.allowsStaticHDR, state: $0.1) }
    }
}

/// Queue state of one item from the shared Rust decision (`queue-state`,
/// core/src/engine/decisions/queue.rs).
struct CoreQueueState: Equatable {
    let isStaticHDR: Bool
    let isConvertible: Bool
    let initialState: PhotoState
    let category: PhotoState
    // The bridge could not answer: nothing is offered for conversion and the item is listed for checking.
    static let unavailable = CoreQueueState(isStaticHDR: false, isConvertible: false, initialState: .inspect, category: .inspect)
}

extension PhotoQueueItem {
    /// One bridge call for every entry. `settings` supplies the direction, the missing-time
    /// policy, the export mode and the per-source cover choices the category reads.
    static func coreQueueStates(_ entries: [(row: ScanRow, allowsStaticHDR: Bool, resultState: PhotoState?)],
                                settings: ConversionSettings) -> [CoreQueueState] {
        guard !entries.isEmpty else { return [] }
        let options: [String:Any] = ["direction":settings.direction.rawValue,"missing_time":settings.missingTime.rawValue,
                                     "export_mode":settings.exportMode.rawValue]
        // coverIndex(for:) resolves symlinks; it can only answer when a cover was chosen.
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
    let id: Int
    let source: String
    let output: String?
    let state: PhotoState
    let detail: String
}

/// What a finished batch means, decided by the shared Rust core in one call
/// (`batch-outcome`, core/src/engine/decisions/batch_outcome.rs): each row's category
/// (unchanged copies and static photos apart from the run status), the counts as shown
/// (historical reports without a `copied` counter), the summary with the static photos
/// split from the skipped ones, and the completion status.
struct ConversionReport {
    let url: URL?
    let counts: [String: Int]
    let entries: [ReportEntry]
    let cancelled: Bool
    let summary: String
    /// Completion status line (stopped / finished with failures / complete).
    let status: String
    init(_ outcome: BatchOutcome) {
        url = outcome.report; cancelled = outcome.cancelled
        let v = CoreBatchOutcome.reply(outcome)
        counts = v["counts"] as? [String:Int] ?? outcome.counts
        entries = (v["items"] as? [[String:Any]] ?? []).enumerated().map { index, item in
            ReportEntry(id: index, source: item["source"] as? String ?? "", output: item["output"] as? String,
                        state: (item["category"] as? String).flatMap(PhotoState.init(rawValue:)) ?? .failed,
                        detail: item["detail"] as? String ?? "")
        }
        summary = v["summary"] as? String ?? ""
        status = v["status"] as? String ?? ""
    }
}

/// The settings a conversion job runs with, decided by the shared Rust core in one call
/// per job (`batch-job-settings`): with no motion target outside a burst the job runs as
/// plain Live Photos (primary track, no cover choices); a confirmed manual midpoint for
/// any target forces the midpoint capture time.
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
/// Keeping these fields off `WorkspaceModel` prevents progress ticks from broadcasting
/// `WorkspaceModel.objectWillChange` across the entire photo grid view tree.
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
        flushWorkItem?.cancel()
        flushWorkItem = nil
        pendingStatus = nil
        pendingCurrentFile = nil
        pendingProgress = nil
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
        if elapsed >= throttleIntervalNS {
            flushPending()
            return
        }
        guard flushWorkItem == nil else { return }
        let remainingNS = throttleIntervalNS - elapsed
        let item = DispatchWorkItem { [weak self] in
            self?.flushPending()
        }
        flushWorkItem = item
        DispatchQueue.main.asyncAfter(deadline: .now() + .nanoseconds(Int(remainingNS)), execute: item)
    }

    func flushPending() {
        flushWorkItem?.cancel()
        flushWorkItem = nil
        let s = pendingStatus; pendingStatus = nil
        let f = pendingCurrentFile; pendingCurrentFile = nil
        let p = pendingProgress; pendingProgress = nil
        if let s = s, self.status != s { self.status = s }
        if let f = f, self.currentFile != f { self.currentFile = f }
        if let p = p, self.progress != p { self.progress = p }
        lastPublishUptime = DispatchTime.now().uptimeNanoseconds
    }
}

final class WorkspaceModel: ObservableObject {
    let progressState = WorkspaceProgressState()
    @Published private(set) var settings = ConversionSettings() { didSet { derivedRevision &+= 1 } }
    @Published private(set) var phase: TaskPhase = .idle
    @Published private(set) var sources: [URL] = []
    @Published private(set) var sourceLabel = "尚未选择原片"
    @Published private(set) var output: URL?
    @Published private(set) var items: [PhotoQueueItem] = [] { didSet { derivedRevision &+= 1 } }
    @Published private(set) var burstGroups: [BurstGroup] = [] {
        didSet { burstMembership = Self.membership(burstGroups); derivedRevision &+= 1 }
    }
    // Views read the scope/ready plan many times per body pass. Every input of
    // that plan bumps this revision, and the plan is rebuilt lazily once per
    // revision instead of once per call (which made large queues quadratic).
    private var derivedRevision = 0
    private final class DerivedPlan {
        var revision = -1
        var scope: [PhotoQueueItem]?
        var ready: [PhotoQueueItem]?
        var readiness: [String:Bool] = [:]
        var timeCandidates: [String:Bool] = [:]
        var availableLive: Bool?
        // actionBlockingReason for every queue item, from one core call.
        var blocking: [String:String?]?
        // category for every queue item, from one core call.
        var categories: [String:(item: PhotoQueueItem, category: PhotoState)]?
        var visible: [PhotoQueueScope:[PhotoQueueItem]] = [:]
        var sourceSignature: Int?
    }
    private let derivedPlan = DerivedPlan()
    private var plan: DerivedPlan {
        if derivedPlan.revision != derivedRevision {
            derivedPlan.revision = derivedRevision
            derivedPlan.scope = nil; derivedPlan.ready = nil; derivedPlan.readiness = [:]; derivedPlan.timeCandidates = [:]
            derivedPlan.availableLive = nil; derivedPlan.blocking = nil; derivedPlan.categories = nil; derivedPlan.visible = [:]; derivedPlan.sourceSignature = nil
        }
        return derivedPlan
    }
    // Filename time inference is a pure function of name and zone; keep it out of render passes.
    private var inferredTimes: [String:PhotoTimeRepair.InferredTime?] = [:]
    func inferredTime(_ item: PhotoQueueItem, zone: TimeZone) -> PhotoTimeRepair.InferredTime? {
        let filename = timeOriginalFilename(item), key = zone.identifier + "|" + filename
        if let cached = inferredTimes[key] { return cached }
        let value = PhotoTimeRepair.inferredTime(filename:filename,zone:zone)
        if inferredTimes.count > 20_000 { inferredTimes = [:] }
        inferredTimes[key] = value
        return value
    }
    /// Changes only when a source path or file version in the queue changes.
    var sourceSignature: Int {
        if let value = plan.sourceSignature { return value }
        var hasher = Hasher()
        for item in items {
            hasher.combine(item.id); hasher.combine(item.row.version?.manualSignature ?? "")
        }
        let value = hasher.finalize(); plan.sourceSignature = value
        return value
    }
    // Member path -> group index. Views and readiness checks ask this per photo;
    // a linear scan of every group's members made large burst queues quadratic.
    private var burstMembership: [String:Int] = [:]
    private static func membership(_ groups: [BurstGroup]) -> [String:Int] {
        var result: [String:Int] = [:]
        for (index,group) in groups.enumerated() { for member in group.members where result[member.source] == nil { result[member.source] = index } }
        return result
    }
    func burstGroup(containing id: String) -> BurstGroup? {
        guard let index = burstMembership[id], burstGroups.indices.contains(index) else { return nil }
        return burstGroups[index]
    }
    @Published var burstReviewPresented = false
    private var burstApproved = false
    private var burstOutput: URL?
    func burstChoice(_ group: BurstGroup) -> BurstChoice {
        if let choice = settings.burstChoices?[group.id], choice.signature == group.signature { return choice }
        return BurstChoice(signature:group.signature,representative:group.representative)
    }
    func setBurstChoice(_ group: BurstGroup, representative: String? = nil, independent: Bool? = nil) {
        guard !isBusy, !sharing, burstGroups.contains(where:{ $0.id == group.id && $0.signature == group.signature }) else { return }
        var choice = burstChoice(group)
        if let representative = representative, group.members.contains(where:{ $0.source == representative }) { choice.representative = representative }
        if let independent = independent { choice.independent = independent }
        updateSettings { $0.burstChoices = ($0.burstChoices ?? [:]).merging([group.id:choice],uniquingKeysWith:{ _,new in new }) }
    }
    func selectBurst(_ group: BurstGroup, selected: Bool) {
        guard !isBusy, !sharing else { return }
        if !hasExplicitSelection {
            for item in migrationScopeItems { selectedIDs.insert(item.id); selectionVersions[item.id] = item.row.version }
        }
        hasExplicitSelection = true
        for member in group.members {
            if selected { selectedIDs.insert(member.source); selectionVersions[member.source] = SourceVersion.read(URL(fileURLWithPath:member.source)) }
            else { selectedIDs.remove(member.source); selectionVersions[member.source] = nil }
        }
    }
    func setBurstMember(_ member: BurstMember, selected: Bool) {
        guard !isBusy, !sharing else { return }
        if !hasExplicitSelection {
            for item in migrationScopeItems { selectedIDs.insert(item.id); selectionVersions[item.id] = item.row.version }
        }
        hasExplicitSelection = true
        if selected { selectedIDs.insert(member.source); selectionVersions[member.source] = SourceVersion.read(URL(fileURLWithPath:member.source)) }
        else { selectedIDs.remove(member.source); selectionVersions[member.source] = nil }
    }
    func burstSelectedCount(_ group: BurstGroup) -> Int {
        group.members.filter { !hasExplicitSelection || selectedIDs.contains($0.source) }.count
    }
    var selectedBurstGroups: [BurstGroup] { burstGroups.filter { burstSelectedCount($0) > 0 && $0.supported } }
    func burstBlockingReason(_ group: BurstGroup) -> String? {
        let count = burstSelectedCount(group), choice = burstChoice(group)
        if count == 0 { return nil }
        if settings.direction != .toApple { return "连拍目前仅支持 Apple 目标" }
        if !group.supported { return group.reason }
        if choice.independent { return nil }
        if count != group.members.count { return "只选择了部分成员；请选择全组，或显式按独立照片导出" }
        if !group.ordered { return group.reason }
        if count > 1 && !group.members.contains(where:{ $0.source == choice.representative }) { return "请选择代表帧" }
        return nil
    }
    func continueBurstConversion() {
        guard selectedBurstGroups.allSatisfy({ burstBlockingReason($0) == nil }) else { return }
        burstReviewPresented = false; burstApproved = true
        let output = burstOutput; burstOutput = nil
        start(outputOverride:output); burstApproved = false
    }
    private func rebuildBurstGroups() {
        do {
            // Only rows carrying burst frame metadata can form a group; skip the
            // engine round trip (and JSON for every row) on the main thread otherwise.
            let rows = items.filter { $0.row.burst != nil }
            guard !rows.isEmpty else {
                burstGroups = []; settings.burstChoices = settings.burstChoices.map { _ in [:] }; return
            }
            let result = try RustCore.engine(["mode":"burst-plan","scan_rows":rows.map { RustCore.rowJSON($0.row) }])
            let data = try JSONSerialization.data(withJSONObject:result["groups"] ?? [])
            burstGroups = try JSONDecoder().decode([BurstGroup].self,from:data)
            let signatures = Dictionary(uniqueKeysWithValues:burstGroups.map { ($0.id,$0.signature) })
            settings.burstChoices = settings.burstChoices?.filter { signatures[$0.key] == $0.value.signature }
        } catch { burstGroups = []; notice = error.localizedDescription }
    }
    @Published private(set) var queueScope: PhotoQueueScope = .ready
    private var followsConversionResults = false
    func selectQueueScope(_ scope: PhotoQueueScope) {
        if scope != queueScope { followsConversionResults = false }
        queueScope = scope
    }
    // Preview focus is independent of the global conversion selection.
    @Published var selection: String?
    @Published private(set) var selectedIDs: Set<String> = [] { didSet { derivedRevision &+= 1 } }
    @Published private(set) var hasExplicitSelection = false { didSet { derivedRevision &+= 1 } }
    @Published var manualPromptPresented = false
    @Published private(set) var manualPreparation = false
    private struct ManualPlan {
        let id = UUID()
        let output: URL?
        let readyIDs: Set<String>
        var answered = false
    }
    private var manualPlan: ManualPlan?
    private var pendingOutput: URL?
    private var manualVersions: [String: SourceVersion] = [:]
    private var selectionVersions: [String: SourceVersion] = [:]

    private struct CandidateCapability {
        let version: SourceVersion
        let request: UUID
        var available: Bool?
    }
    @Published private var candidateCapabilities: [String:CandidateCapability] = [:]
    private static let candidateQueue = DispatchQueue(label:"MomentStays.cover-capabilities",qos:.utility)
    // Metadata only: the existing auxiliary candidate list, never main-frame decoding.
    var inspectCoverCandidates: (URL, @escaping (Bool) -> Void) -> Void = { source, completion in
        WorkspaceModel.candidateQueue.async {
            let value = try? RustCore.engine(["mode":"preview-cover","input":source.path,"direction":"to-apple"])
            let available = !(value?["candidates"] as? [[String:Any]] ?? []).isEmpty
            DispatchQueue.main.async { completion(available) }
        }
    }
    // Called per row per render: no file IO here. The capability is bound to the
    // scanned version, the callback rechecks the file, and choosing a cover
    // revalidates the version again (selectCover expectedVersion).
    func hasCoverCandidates(_ item: PhotoQueueItem) -> Bool {
        guard settings.direction == .toApple, !item.requiresManualFrame,
              let entry = candidateCapabilities[item.id], entry.version == item.row.version else { return false }
        return entry.available == true
    }
    func requestCoverCandidates(_ item: PhotoQueueItem) {
        guard !isPreview, settings.direction == .toApple, item.isMotion, !item.requiresManualFrame,
              let version = item.row.version, SourceVersion.read(item.source) == version else { return }
        if candidateCapabilities[item.id]?.version == version { return }
        let request = UUID()
        candidateCapabilities[item.id] = CandidateCapability(version:version,request:request,available:nil)
        inspectCoverCandidates(item.source) { [weak self] available in
            guard let self = self, self.settings.direction == .toApple,
                  self.candidateCapabilities[item.id]?.request == request,
                  SourceVersion.read(item.source) == version,
                  self.items.contains(where:{ $0.id == item.id && $0.row.version == version }) else { return }
            self.candidateCapabilities[item.id]?.available = available
        }
    }

    func toggleSelection(_ item: PhotoQueueItem) {
        guard !isBusy, !sharing else { return }
        hasExplicitSelection = true
        if selectedIDs.remove(item.id) == nil {
            selectedIDs.insert(item.id)
            selectionVersions[item.id] = SourceVersion.read(item.source)
        } else { selectionVersions[item.id] = nil }
    }
    // Commit a marquee selection once on mouse-up, including an explicit empty set.
    func setExplicitSelection(_ ids: Set<String>) {
        guard !isBusy, !sharing else { return }
        let valid = ids.intersection(Set(items.map(\.id)))
        let added = valid.subtracting(selectedIDs)
        selectionVersions = selectionVersions.filter { valid.contains($0.key) }
        for item in items where added.contains(item.id) {
            selectionVersions[item.id] = SourceVersion.read(item.source)
        }
        hasExplicitSelection = true
        selectedIDs = valid
    }
    /// ⌘A in the photo browser: add every photo the current filters show.
    var canSelectAllPhotos: Bool {
        [.importPhotos,.conversion].contains(workspaceStep) && !isBusy && !sharing && !visibleMigrationItems(in:.all).isEmpty
    }
    func selectAllVisiblePhotos() {
        guard canSelectAllPhotos else { return }
        setExplicitSelection(selectedIDs.union(visibleMigrationItems(in:.all).map(\.id)))
    }
    func clearSelection() {
        guard !isBusy, !sharing else { return }
        selectedIDs = []; selectionVersions = [:]; hasExplicitSelection = false
    }
    var manualItems: [PhotoQueueItem] { items.filter { category($0) == .manual } }
    private var conversionItems: [PhotoQueueItem] {
        items.filter { actionBlockingReason($0) == nil && $0.isConvertible && ($0.row.burst == nil || settings.direction == .toApple) && category($0) != .manual &&
            (hasExplicitSelection ? selectedIDs.contains($0.id) : [.ready,.converted].contains(category($0))) }
    }
    func confirmManualMidpoint(_ item: PhotoQueueItem) {
        guard !isBusy, !sharing, !item.requiresManualFrame, category(item) == .manual,
              let version = SourceVersion.read(item.source), item.row.version == nil || item.row.version == version else { return }
        manualVersions[item.id] = version
        updateSettings { $0.manualMidpoints = ($0.manualMidpoints ?? [:]).merging([item.id:true],uniquingKeysWith:{ _,new in new }) }
    }
    private static let manualHashQueue = DispatchQueue(label:"MomentStays.manual-frame-hash",qos:.userInitiated)
    private var manualFrameRequest: UUID?
    // Hashing a whole original can take seconds; it runs off the main thread and
    // the choice is committed only if the request, file version and queue still match.
    func confirmManualFrame(_ choice: ManualCoverChoice, for item: PhotoQueueItem) {
        func valid(_ version: SourceVersion) -> Bool {
            !isBusy && !sharing && settings.direction == .toApple && item.requiresManualFrame &&
                SourceVersion.read(item.source) == version && version == item.row.version &&
                items.contains(where:{ $0.id == item.id && $0.row.version == version })
        }
        guard let version = SourceVersion.read(item.source), valid(version),
              choice.source_version == version.manualSignature, choice.track_index == 0, choice.frame_index >= 0 else {
            notice = "来源发生变化，请重新扫描并选帧"; return
        }
        let request = UUID(); manualFrameRequest = request
        let source = item.source
        Self.manualHashQueue.async { [weak self] in
            let hash = try? NativeBatch.hashFile(source)
            DispatchQueue.main.async {
                guard let self = self, self.manualFrameRequest == request else { return }
                self.manualFrameRequest = nil
                guard hash == choice.source_sha256, valid(version) else {
                    self.notice = "来源发生变化，请重新扫描并选帧"; return
                }
                self.manualVersions[item.id] = version
                self.updateSettings {
                    $0.manualCovers = ($0.manualCovers ?? [:]).merging([item.id:choice],uniquingKeysWith:{ _,new in new })
                    $0.coverSelections?[item.id] = nil; $0.manualMidpoints?[item.id] = nil
                    $0.track = .primary; $0.exportMode = .livePhoto
                }
            }
        }
    }
    func resolveManualPrompt(process: Bool?) {
        // SwiftUI can clear the presentation binding before or after the action.
        // Keep the run plan independent of that transient visibility state.
        guard var plan = manualPlan, !plan.answered else { return }
        plan.answered = true; manualPlan = plan
        manualPromptPresented = false
        guard let process = process else { cancelManualPreparation(); return }
        if process { manualPreparation = true }
        else {
            // Leave the native alert event before allocating a job or another sheet.
            DispatchQueue.main.async { [weak self] in
                guard let self = self, self.manualPlan?.id == plan.id else { return }
                self.launchConversion(outputOverride:plan.output,following:self.followsConversionResults,targetIDs:plan.readyIDs)
            }
        }
    }
    func cancelManualPreparation() {
        manualPromptPresented = false; manualPreparation = false; pendingOutput = nil; manualPlan = nil; followsConversionResults = false
    }
    func continueManualConversion() {
        guard manualPreparation else { return }
        // Unconfirmed items are skipped for this run only.
        launchConversion(outputOverride:pendingOutput, following:followsConversionResults)
    }
    var status: String {
        get { progressState.status }
        set { progressState.updateImmediate(status: newValue) }
    }
    @Published private(set) var notice: String?
    // Shown once the rescan that a stale plan triggers has finished (begin() clears notice).
    private var noticeAfterScan: String?
    var currentFile: String {
        get { progressState.currentFile }
        set { progressState.updateImmediate(currentFile: newValue) }
    }
    var progress: Double? {
        get { progressState.progress }
        set { progressState.updateImmediate(progress: .some(newValue)) }
    }
    @Published private(set) var report: ConversionReport?
    @Published var errorMessage: String?
    @Published var deliverySummary = ""
    @Published var librarySummary = ""
    @Published var libraryMonitoring = false
    @Published var shareReady = false
    @Published var sharing = false
    @Published var recentTasksAvailable = false
    @Published var recentOutput: URL?
    @Published var workspaceStep: WorkspaceStep = .direction
    @Published private(set) var resultScopeIDs: Set<String>?
    @Published var settingsPresented = false
    @Published var advancedExpanded = false
    @Published var experimentalExpanded = false
    @Published var detailExpanded = false
    @Published var previewVisible = false
    @Published var sourceMenuRequested = false
    @Published private(set) var migrationTargetConfirmed = false
    @Published var migrationReviewPresented = false
    @Published var migrationFeatureFilters: Set<MigrationPhotoFeature> = [] { didSet { derivedRevision &+= 1 } }
    @Published var migrationSearch = "" { didSet { derivedRevision &+= 1 } }
    @Published var migrationSearchExpanded = false
    @Published var migrationSource: String? { didSet { derivedRevision &+= 1 } }
    @Published var unconvertedExport: UnconvertedExportChoice = .none
    @Published var unconvertedExportLocation: UnconvertedExportChoice = .sameLocation
    @Published var unconvertedOutput: URL?
    @Published var resultExportAvailable = false
    @Published var reviewedMigration: MigrationReviewSnapshot?
    private(set) var migrationOriginalRows: [ScanRow] = []
    private(set) var isPreview = false

    var prepareConversion: (ConversionSettings, URL) throws -> URL = { _, output in output }
    var onConversionFinished: (BatchOutcome, ConversionSettings) -> Void = { _, _ in }
    var presentExistingOutput: ExistingOutputPresenter = { _, _, reply in reply(.cancel) }
    var cancelPlatformActivity: () -> Void = {}
    private let service: ConversionServing
    private var token = StopToken()
    private var operation = UUID()
    private var scanComplete = false
    private var inspectionActive = false
    private var rowIndices: [String: Int] = [:]
    private var sourceOrigins: [String: LibraryOrigin] = [:] { didSet { derivedRevision &+= 1 } }
    private var coverVersions: [String:SourceVersion] = [:]
    private struct OutputChoice {
        let destination: OutputDestination; let confirmed: Bool?; let folder: URL?
        let albumID: String?; let albumTitle: String
    }
    private var outputChoices: [ConversionDirection:OutputChoice] = [:]

    init(service: ConversionServing = ConversionService()) { self.service = service }
    var isBusy: Bool { phase.isBusy }
    var manualDecisionPending: Bool { manualPlan != nil || migrationReviewPresented || reviewedMigration != nil }
    var outputIsChosen: Bool { settings.destination != .ask && settings.outputConfirmed == true && (settings.destination.usesCache || output != nil) }
    func selectDeliveryMode(_ value: OutputDestination) {
        guard settings.direction.exportsAndroid, !isBusy, !sharing, settings.destinations.contains(value) else { return }
        let confirmedFolder = settings.outputConfirmed == true && !settings.destination.usesCache
        updateSettings { $0.destination = value; $0.outputConfirmed = value.usesCache || confirmedFolder }
    }
    var canStart: Bool { manualPlan == nil && !isBusy && !sharing && !manualPreparation && !manualPromptPresented && scanComplete && outputIsChosen && (!conversionItems.isEmpty || !manualItems.isEmpty) }
    var canSwitchDirection: Bool { !sharing && (!isBusy || phase == .scanning || phase == .projecting) }
    var canAppendSources: Bool { !sharing && !isPreview && (!isBusy || inspectionActive && [.scanning,.projecting,.stopping].contains(phase)) }
    var canRescan: Bool { !isBusy && !sharing && !sources.isEmpty && !isPreview }
    var outputToOpen: URL? { settings.destination.usesCache ? recentOutput : output }
    var canOpenOutput: Bool {
        guard !isPreview, let url = outputToOpen else { return false }
        return (try? url.resourceValues(forKeys: [.isDirectoryKey]).isDirectory) == true
    }
    var outputOpenHelp: String { canOpenOutput ? "打开输出文件夹" : "输出文件夹尚未创建，转换后可打开" }
    var canStop: Bool { isBusy && phase != .stopping && !isPreview }
    var selectedItem: PhotoQueueItem? { items.first { $0.id == selection } }
    var motionCount: Int { items.filter { $0.isConvertible }.count }
    func category(_ item: PhotoQueueItem) -> PhotoState {
        if plan.categories == nil {
            let value = PhotoQueueItem.categories(items, settings: settings)
            plan.categories = Dictionary(zip(items.map(\.id), zip(items, value).map { (item: $0.0, category: $0.1) }),
                                         uniquingKeysWith: { first, _ in first })
        }
        // A copy that differs from the queue's own item is answered on its own.
        if let cached = plan.categories?[item.id], cached.item.sameQueueFacts(item) { return cached.category }
        return item.category(settings:settings)
    }
    func displayState(_ item: PhotoQueueItem) -> PhotoState {
        let category = category(item)
        return category == .converted && item.state == .copied ? .copied : category
    }
    var issueCount: Int { items.filter { category($0) == .inspect }.count }

    func selectCover(_ index: Int?, for source: URL, expectedVersion: SourceVersion? = nil) {
        guard expectedVersion == nil || SourceVersion.read(source) == expectedVersion else { notice = "来源发生变化，请重新扫描并选择封面"; return }
        guard !isBusy, !sharing, settings.direction == .toApple, index == nil || index! >= 0 else { return }
        let key = NativeBatch.normalized(source).path
        coverVersions[key] = index == nil ? nil : SourceVersion.read(source)
        updateSettings {
            var choices = $0.coverSelections ?? [:]
            choices[key] = index
            $0.coverSelections = choices.isEmpty ? nil : choices
            if index != nil { $0.track = .primary }
        }
    }

    func updateSettings(_ change: (inout ConversionSettings) -> Void) {
        guard canSwitchDirection else { return }
        notice = nil
        var next = settings; change(&next)
        let directionChanged = next.direction != settings.direction
        guard !isBusy || directionChanged else { return }
        if directionChanged {
            candidateCapabilities = [:]
            cancelManualPreparation()
            // An original-export plan and its folder were chosen for the previous
            // route; never carry them silently into a different target.
            unconvertedExport = .none; unconvertedOutput = nil; reviewedMigration = nil
            outputChoices[settings.direction] = OutputChoice(destination:settings.destination,confirmed:settings.outputConfirmed,folder:output,albumID:settings.albumID,albumTitle:settings.albumTitle)
            if let saved = outputChoices[next.direction] {
                next.destination = saved.destination; next.outputConfirmed = saved.confirmed
                next.albumID = saved.albumID; next.albumTitle = saved.albumTitle; output = saved.folder
            } else {
                next.destination = next.direction == .toApple ? .ask : .folder
                next.outputConfirmed = false
            }
        }
        if next.photoTimeRepair == true && (settings.photoTimeRepair != true || next.photoTimeReference == nil) {
            next.photoTimeReference = Date().timeIntervalSince1970
            next.photoTimeZone = TimeZone.current.identifier
        }
        next.normalize()
        let changed = next.options.json as NSDictionary != settings.options.json as NSDictionary || next.coverSelections != settings.coverSelections || next.manualMidpoints != settings.manualMidpoints || next.manualCovers != settings.manualCovers || next.burstChoices != settings.burstChoices
        settings = next
        if changed {
            report = nil
            for index in items.indices { items[index].resultState = nil; items[index].resultDetail = nil }
        }
        if directionChanged && !sources.isEmpty && !isPreview {
            token.cancel(); refresh(projection:true,preservingResults:false)
        }
    }

    func chooseSources(_ urls: [URL], label: String? = nil, defaultOutput: URL? = nil) {
        guard !isBusy, !sharing, !isPreview, let first = urls.first else { return }
        sources = Array(Set(urls.filter { $0.isFileURL }.map { NativeBatch.normalized($0) })).sorted { $0.path < $1.path }
        guard !sources.isEmpty else { return }
        sourceLabel = label ?? (sources.count == 1 ? sources[0].lastPathComponent : "\(sources.count) 个文件／文件夹")
        let base = NativeBatch.root(NativeBatch.normalized(first))
        output = defaultOutput ?? base.deletingLastPathComponent().appendingPathComponent(base.lastPathComponent + (settings.direction.exportsAndroid ? " Motion Photos" : " Live Photos"))
        items = []; resultScopeIDs = nil; burstGroups = []; burstReviewPresented = false; burstOutput = nil; settings.burstChoices = nil
        selection = nil; report = nil; sourceOrigins = [:]
        settings.coverSelections = nil
        candidateCapabilities = [:]; coverVersions = [:]; manualVersions = [:]; settings.manualMidpoints = nil; settings.manualCovers = nil; clearSelection(); cancelManualPreparation()
        rescan()
    }

    // Manual additions extend the current batch. Automatic monitoring keeps its
    // existing replacement semantics through chooseSources(_:).
    func appendSources(_ urls: [URL], label: String? = nil, defaultOutput: URL? = nil, origins: [String: LibraryOrigin] = [:]) {
        guard canAppendSources else { return }
        func identity(_ origin: LibraryOrigin) -> String { "\(origin.assetID)|\(origin.version)|\(origin.edited)" }
        var known = Set(sourceOrigins.values.map(identity))
        let incoming = Set(urls.filter { $0.isFileURL }.map { NativeBatch.normalized($0) }.filter { url in
            guard let origin = origins[url.path] else { return true }
            return known.insert(identity(origin)).inserted
        })
        let merged = Set(sources).union(incoming).sorted { $0.path < $1.path }
        guard !merged.isEmpty else { return }
        guard merged != sources else { let message = "这些来源已在列表中"; notice = message; status = message; return }
        if let output = output, settings.outputConfirmed == true, !settings.destination.usesCache {
            do { try CoreInputSelection.validateOutput(sources:merged,output:output) }
            catch { errorMessage = error.localizedDescription; return }
        }
        let wasEmpty = sources.isEmpty
        resultScopeIDs = nil
        sources = merged
        sourceOrigins.merge(origins.filter { incoming.contains(URL(fileURLWithPath:$0.key)) },uniquingKeysWith:{ _,new in new })
        sourceLabel = wasEmpty ? (label ?? (merged.count == 1 ? merged[0].lastPathComponent : "\(merged.count) 个文件／文件夹")) : "多处来源 · \(merged.count) 项"
        if output == nil, let first = merged.first {
            let base = NativeBatch.root(first)
            output = defaultOutput ?? base.deletingLastPathComponent().appendingPathComponent(base.lastPathComponent + (settings.direction.exportsAndroid ? " Motion Photos" : " Live Photos"))
        }
        shareReady = false; deliverySummary = ""
        token.cancel()
        refresh(projection:false,preservingResults:true)
    }

    func clearSources() {
        guard !isBusy, !sharing else { return }
        operation = UUID(); token.cancel(); service.clearInspections()
        migrationSource = nil; migrationSearch = ""; migrationFeatureFilters = []; reviewedMigration = nil
        sources = []; items = []; burstGroups = []; burstReviewPresented = false; burstOutput = nil; settings.burstChoices = nil
        resultScopeIDs = nil
        selection = nil; rowIndices = [:]; sourceOrigins = [:]; scanComplete = false
        sourceLabel = "尚未选择原片"; settings.coverSelections = nil
        candidateCapabilities = [:]; coverVersions = [:]; manualVersions = [:]; settings.manualMidpoints = nil; settings.manualCovers = nil; clearSelection(); cancelManualPreparation()
        phase = .idle; status = "选择照片或文件夹，开始转换"
        report = nil; errorMessage = nil; notice = nil; currentFile = ""; progress = nil
        deliverySummary = ""; librarySummary = ""; shareReady = false; detailExpanded = false
        unconvertedExport = .none; unconvertedOutput = nil; noticeAfterScan = nil
    }

    func setOutput(_ url: URL) {
        guard !isBusy, !sharing, !isPreview else { return }
        do {
            let destination = NativeBatch.normalized(url)
            try CoreInputSelection.validateOutput(sources: sources, output: destination)
            guard (try? destination.resourceValues(forKeys: [.isDirectoryKey]).isDirectory) == true else {
                throw Failure("请选择一个输出文件夹")
            }
            if output != destination {
                report = nil
                for index in items.indices { items[index].resultState = nil; items[index].resultDetail = nil }
            }
            output = destination; notice = nil
            if settings.direction == .toApple {
                if settings.destination == .ask { settings.destination = .folder }
            }
            settings.outputConfirmed = true
        } catch { errorMessage = error.localizedDescription }
    }

    func confirmOutput(destination: OutputDestination, folder: URL?, albumID: String?, albumTitle: String?) {
        guard !isBusy, !sharing, settings.direction == .toApple,
              [.folder,.photos,.folderAndPhotos].contains(destination),
              settings.exportMode != .auxiliaryOnly || destination == .folder else { return }
        if destination != .photos {
            guard let folder = folder else { return }
            do {
                try CoreInputSelection.validateOutput(sources:sources,output:folder)
                guard try folder.resourceValues(forKeys:[.isDirectoryKey]).isDirectory == true else { throw Failure("请选择一个输出文件夹") }
            } catch { errorMessage = error.localizedDescription; return }
        }
        if destination.importsPhotos, albumTitle?.trimmingCharacters(in:.whitespacesAndNewlines).isEmpty != false { return }
        updateSettings {
            $0.destination = destination; $0.outputConfirmed = true
            if let albumTitle = albumTitle { $0.albumTitle = albumTitle; $0.albumID = albumID }
        }
        if let folder = folder { output = NativeBatch.normalized(folder) }
    }

    @discardableResult private func begin(_ phase: TaskPhase, message: String) -> UUID {
        operation = UUID(); token = StopToken()
        self.phase = phase; status = message; currentFile = ""; progress = nil; errorMessage = nil; notice = nil
        return operation
    }

    func rescan(preservingResults: Bool = false) {
        guard canRescan else { return }
        refresh(projection:false,preservingResults:preservingResults)
    }
    private func invalidateCoverSelections(_ sources:Set<String>) {
        for source in sources {
            candidateCapabilities[source] = nil
            coverVersions.removeValue(forKey:source); manualVersions[source] = nil
            settings.manualMidpoints?[source] = nil; settings.manualCovers?[source] = nil
            selectedIDs.remove(source); selectionVersions[source] = nil
        }
        guard var choices = settings.coverSelections else { return }
        let count = choices.count
        for source in sources { choices.removeValue(forKey:source) }
        if choices.count != count { settings.coverSelections = choices.isEmpty ? nil : choices }
    }
    private func refresh(projection:Bool, preservingResults:Bool) {
        cancelManualPreparation()
        let versions = Dictionary(items.compactMap { item in item.row.version.map { (item.id,$0) } },uniquingKeysWith:{ first,_ in first }).merging(coverVersions,uniquingKeysWith:{ _,cover in cover }).merging(manualVersions,uniquingKeysWith:{ _,new in new }).merging(selectionVersions,uniquingKeysWith:{ _,new in new })
        let changed = Set(versions.compactMap { SourceVersion.read(URL(fileURLWithPath:$0.key)) != $0.value ? $0.key : nil })
        invalidateCoverSelections(changed)
        func changedSources(_ rows:[ScanRow]) -> Set<String> {
            Set(rows.compactMap { row in
                guard let previous = versions[row.source.path], previous != row.version else { return nil }
                return row.source.path
            })
        }
        let retained = preservingResults ? Dictionary(items.map { ($0.id,$0) },uniquingKeysWith:{ first,_ in first }) : [:]
        func queueItems(_ rows: [ScanRow]) -> [PhotoQueueItem] {
            PhotoQueueItem.make(rows.map { (row: $0, allowsStaticHDR: sourceOrigins[$0.source.path] == nil && ($0.hdr != "OPPO UHDR（实验）" || settings.direction == .toApple)) }).map { made in
                var item = made
                if let old = retained[item.id], old.row.version != nil, old.row.version == item.row.version {
                    item.resultState = old.resultState; item.resultDetail = old.resultDetail
                    item.originalDelivery = old.originalDelivery; item.originalExportState = old.originalExportState
                    item.originalExportOutput = old.originalExportOutput
                }
                return item
            }
        }
        let phase: TaskPhase = projection ? .projecting : .scanning
        let id = begin(phase, message: projection ? "正在切换转换方向…" : "正在检查照片…"), currentToken = token
        report = nil; scanComplete = false; inspectionActive = true; rowIndices = [:]
        if !preservingResults { items = [] }
        else { items.removeAll { changed.contains($0.id) } }
        var streamed = Dictionary(items.map { ($0.id,$0) },uniquingKeysWith:{ first,_ in first })
        func merge(_ rows:[ScanRow]) -> [PhotoQueueItem] {
            for item in queueItems(rows) { streamed[item.id] = item }
            return streamed.values.sorted { $0.relative.localizedStandardCompare($1.relative) == .orderedAscending }
        }
        let inspect = projection ? service.project : service.scan
        inspect(sources,settings.direction,currentToken, { [weak self] rows in
            guard let self = self, self.operation == id, self.phase == phase else { return }
            self.invalidateCoverSelections(changedSources(rows))
            self.items = merge(rows)
        }, { [weak self] index, total in
            guard let self = self, self.operation == id, self.phase == phase else { return }
            let text = projection ? "正在检查来源变化 \(index) / \(total)" : "正在检查 \(index) / \(total)"
            let value: Double? = total > 0 ? Double(index) / Double(total) : nil
            if total > 0 && index >= total {
                self.progressState.updateImmediate(status: text, progress: .some(value))
            } else {
                self.progressState.updateThrottled(status: text, progress: .some(value))
            }
        }, { [weak self] result in
            guard let self = self, self.operation == id else { return }
            self.inspectionActive = false
            switch result {
            case .success(let rows):
                self.invalidateCoverSelections(changedSources(rows))
                if !currentToken.isCancelled { self.invalidateCoverSelections(Set(versions.keys).subtracting(rows.map { $0.source.path })) }
                self.scanComplete = !currentToken.isCancelled
                self.items = currentToken.isCancelled ? merge(rows).filter { $0.row.version == nil || SourceVersion.read($0.source) == $0.row.version } : queueItems(rows)
                self.rebuildBurstGroups()
                let valid = Set(self.items.map(\.id))
                self.selectedIDs.formIntersection(valid)
                self.invalidateCoverSelections(Set(self.manualVersions.keys).subtracting(valid))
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

    /// A reviewed plan that could not start (sources changed, output invalid, nothing
    /// left to run) must not strand the user on the results step with a stale plan.
    /// Return to an actionable step and say why; changed sources are rechecked.
    func recoverFromUnstartedReview() {
        guard !isBusy, !sharing, workspaceStep == .results else { return }
        let message = notice ?? errorMessage.map { _ in "执行未开始，请检查后重试" } ?? "本轮来源发生变化，请重新检查迁移计划"
        let changed = items.contains { item in item.row.version.map { SourceVersion.read(item.source) != $0 } ?? false }
        resultScopeIDs = nil
        if changed && canRescan {
            noticeAfterScan = message
            workspaceStep = .importPhotos
            rescan(preservingResults:true)
        } else {
            workspaceStep = canReviewMigration ? .preview : migrationTargetConfirmed ? .importPhotos : .direction
            notice = message
        }
    }

    // Legacy direct start (manual-prompt and burst preflight). The app starts every
    // run through the five-step review (approveMigrationReview → MacPlatformServices
    // .consumeMigration → startReviewedMigration); only the model regression tests
    // drive this entry, and no view presents its manual prompt any more.
    func start(outputOverride: URL? = nil) {
        guard canStart, !isPreview, !manualPromptPresented, !manualPreparation else { return }
        if !burstApproved && !selectedBurstGroups.isEmpty {
            burstOutput = outputOverride; burstReviewPresented = true; return
        }
        followsConversionResults = queueScope == .ready
        if queueScope == .ready && !manualItems.isEmpty {
            pendingOutput = outputOverride
            manualPlan = ManualPlan(output:outputOverride,readyIDs:Set(conversionItems.map(\.id)))
            queueScope = .manual // System navigation must not cancel result following.
            manualPromptPresented = true
            return
        }
        resultScopeIDs = nil
        launchConversion(outputOverride:outputOverride, following:followsConversionResults)
    }

    private func launchConversion(outputOverride: URL?, following: Bool, targetIDs: Set<String>? = nil) {
        guard !isBusy, !isPreview else { return }
        guard let output = outputOverride ?? output else { cancelManualPreparation(); notice = "请先选择输出位置"; return }
        manualPlan = nil; manualPreparation = false; pendingOutput = nil
        let targets = targetIDs.map { ids in items.filter { ids.contains($0.id) && isMigrationReady($0) && category($0) != .manual } } ?? conversionItems
        let versions = coverVersions.merging(manualVersions,uniquingKeysWith:{ _,new in new }).merging(selectionVersions,uniquingKeysWith:{ _,new in new })
        let changed = Set(versions.compactMap { SourceVersion.read(URL(fileURLWithPath:$0.key)) != $0.value ? $0.key : nil }).union(items.compactMap { item in
            guard let version = item.row.version, SourceVersion.read(item.source) != version else { return nil }
            return item.id
        })
        invalidateCoverSelections(changed)
        if !changed.isDisjoint(with:Set(targets.map(\.id))) { cancelManualPreparation(); notice = "所选来源发生变化，请重新扫描并确认选择"; return }
        guard !targets.isEmpty else { cancelManualPreparation(); notice = "没有已选择且可转换的照片；未确认的手动项目保留在队列中"; return }
        do { try CoreInputSelection.validateOutput(sources: sources, output: output) }
        catch { errorMessage = error.localizedDescription; return }
        followsConversionResults = following
        manualPreparation = false; pendingOutput = nil; manualPlan = nil
        // Only confirmed unknown-cover sources enter this job. Known timestamps
        // still take precedence in the engine; unconfirmed items never enter it.
        let capturedSettings: ConversionSettings
        do { capturedSettings = try CoreBatchOutcome.jobSettings(settings, targets: targets.map { (motion: $0.isMotion, burst: $0.row.burst != nil, manualMidpoint: settings.manualMidpoints?[$0.id] == true) }) }
        catch { errorMessage = error.localizedDescription; return }
        // Index once: per-target linear searches made starting a large batch quadratic on the main thread.
        let itemIndices = Dictionary(items.enumerated().map { ($0.element.id,$0.offset) },uniquingKeysWith:{ first,_ in first })
        let targetSet = Set(targets.map(\.id))
        if let base = try? CoreInputSelection.selection(targets.map(\.source)).base {
            rowIndices = Dictionary(targets.compactMap { item in
                guard let index = itemIndices[item.id], let relative = try? NativeBatch.relative(item.source,root:base) else { return nil }
                return (relative,index)
            },uniquingKeysWith:{ first,_ in first })
        }
        let destination: URL
        do { destination = try prepareConversion(capturedSettings,output) }
        catch { errorMessage = error.localizedDescription; return }
        var options = capturedSettings.options
        options.photoTimeOriginalNames = sourceOrigins.mapValues { $0.filename }
        options.burstPlans = burstGroups
        for group in burstGroups { options.burstChoices[group.id] = burstChoice(group) }
        let job = ConversionJob(sources: targets.map(\.source), output: destination, options: options, scanRows: targets.map(\.row))
        if resultScopeIDs == nil { resultScopeIDs = Set(targets.map(\.id)) }
        let id = begin(.converting, message: "正在准备转换…"), currentToken = token
        let staticCount = items.filter { $0.state == .static }.count
        report = nil; progress = 0
        for index in items.indices where targetSet.contains(items[index].id) { items[index].resultState = nil; items[index].resultDetail = nil }
        service.run(job: job, token: currentToken, existingOutput: { [weak self] source, target, reply in
            guard let self = self, self.operation == id, !currentToken.isCancelled else { reply(.cancel); return }
            self.phase = .awaitingDecision; self.status = "等待处理已有输出"
            self.presentExistingOutput(source, target) { [weak self] decision in
                if let self = self, self.operation == id, self.phase == .awaitingDecision {
                    self.phase = .converting; self.status = "正在转换…"
                }
                reply(currentToken.isCancelled ? .cancel : decision)
            }
        }, progress: { [weak self] update in
            guard let self = self, self.operation == id else { return }
            let value = Double(update.index) / Double(max(update.total, 1))
            let isTerminal = update.total > 0 && update.index >= update.total
            if self.phase != .stopping && self.phase != .awaitingDecision {
                let text = "处理 \(update.index) / \(update.total)；\(staticCount) 张静态已跳过"
                if isTerminal {
                    self.progressState.updateImmediate(status: text, currentFile: update.relative, progress: .some(value))
                } else {
                    self.progressState.updateThrottled(status: text, currentFile: update.relative, progress: .some(value))
                }
            } else if isTerminal {
                self.progressState.updateImmediate(progress: .some(value))
            } else {
                self.progressState.updateThrottled(progress: .some(value))
            }
            if let index = self.rowIndices[update.relative], self.items.indices.contains(index) {
                self.items[index].resultState = PhotoState(rawValue: update.status) ?? .failed
                self.items[index].resultDetail = update.detail
            }
        }, completion: { [weak self] result in
            guard let self = self, self.operation == id else { return }
            self.cancelPlatformActivity()
            self.currentFile = ""; self.progress = nil
            switch result {
            case .success(let outcome):
                let report = ConversionReport(outcome); self.report = report
                let copied = Set(report.entries.filter { $0.state == .copied }.map(\.source))
                for index in self.items.indices where copied.contains(self.items[index].id) { self.items[index].resultState = .copied }
                self.phase = outcome.cancelled ? .stopped : .completed
                self.status = report.status
                if !outcome.cancelled && !currentToken.isCancelled && self.followsConversionResults { self.queueScope = .completed }
                self.followsConversionResults = false
                self.onConversionFinished(outcome, capturedSettings)
            case .failure(let error): self.fail(error, cancelled: currentToken.isCancelled)
            }
        })
    }

    func purgeTemporaryFiles() { service.purgeInspections() }

    func stop() {
        guard canStop else { return }
        token.cancel(); phase = .stopping
        status = "正在停止，等待资源清理…"
        cancelPlatformActivity()
    }

    func beginLibraryImport() -> UUID? {
        guard settings.direction != .androidToAndroid && settings.direction != .honorToGoogle, !isBusy, !sharing, !isPreview else { return nil }
        return begin(.library, message: "正在选择图库资源…")
    }

    func finishLibraryImport(id: UUID, urls: [URL], error: Error?, output: URL, direction: ConversionDirection = .toAndroid, appending: Bool = true, origins: [String: LibraryOrigin] = [:]) {
        guard operation == id else { return }
        let cancelled = token.isCancelled
        phase = items.isEmpty ? .idle : .ready; progress = nil
        guard !cancelled else { phase = .stopped; status = "图库读取已停止"; return }
        if let error = error { fail(error, cancelled: false); return }
        guard !urls.isEmpty else { status = items.isEmpty ? "选择照片或文件夹，开始转换" : "已取消图库选择"; return }
        // Commit the direction only after import succeeds; cancel preserves the current queue.
        var next = settings; next.direction = direction; next.normalize(); settings = next
        if appending { appendSources(urls,label:"系统图库 · \(urls.count) 张",defaultOutput:output,origins:origins) }
        else { chooseSources(urls,label:"系统图库 · \(urls.count) 张",defaultOutput:output); sourceOrigins = origins }
    }

    func updateLibraryStatus(_ message: String) {
        guard phase == .library else { return }
        status = message
    }

    func beginDelivery(_ message: String) -> StopToken {
        phase = .delivering; token = StopToken(); status = message; progress = nil; currentFile = ""; errorMessage = nil; notice = nil
        return token
    }
    func deliveryProgress(_ message: String) { if phase == .delivering { progressState.updateThrottled(status: message) } }
    func finishDelivery(_ message: String, error: Error? = nil) {
        deliverySummary = message; status = token.isCancelled ? "任务已停止，已完成结果保留" : (report?.counts["failed", default: 0] ?? 0) > 0 ? "已完成，部分文件需要检查" : "转换及交付处理完成"
        phase = token.isCancelled ? .stopped : .completed; progress = nil
        if let error = error { errorMessage = error.localizedDescription }
    }

    private func fail(_ error: Error, cancelled: Bool) {
        phase = cancelled ? .stopped : .failed; progress = nil; currentFile = ""
        status = cancelled ? "任务已停止" : "任务未完成"
        if !cancelled { errorMessage = error.localizedDescription }
    }

    #if UI_DIAGNOSTICS
    func configurePreviewResults() {
        guard isPreview else { return }
        let states: [PhotoState] = [.converted,.copied,.failed]
        let files: [[String:Any]] = items.enumerated().map { index,item in
            let state = states[index % states.count]
            return ["source":item.id,"status":state.rawValue,
                    "processing_kind":state == .copied ? "original-copy" : "conversion",
                    "detail":state == .failed ? "诊断样本：必要资源无法校验，未发布成片；原片保留。" : state == .copied ? "诊断样本：完整原资源已输出，未计为转换。" : "诊断样本：文件已生成并校验；相册交付单独记录。"]
        }
        resultScopeIDs = Set(items.map(\.id))
        report = ConversionReport(BatchOutcome(counts:["converted":files.filter{$0["status"] as? String == "converted"}.count,
            "copied":files.filter{$0["status"] as? String == "copied"}.count,"failed":files.filter{$0["status"] as? String == "failed"}.count],
            report:nil,reportData:["files":files],cancelled:false))
        phase = .completed; status = "诊断结果预览"
    }
    // Synthetic task states exercise toolbar availability without starting a job.
    func configurePreviewTask(_ phase: TaskPhase, interactive: Bool) {
        guard isPreview else { return }
        self.phase = phase
        progress = [.converting,.stopping].contains(phase) ? 0.375 : nil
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
        progress = progressPreview ? 0.375 : nil
        currentFile = progressPreview ? "城市夜景_12.jpg" : ""
    }
    #endif
}

// Presentation plans use the existing checked scan rows. Media decisions and
// resource-copy plans remain owned by the Rust engine.
extension WorkspaceModel {
    var canImportSources: Bool { migrationTargetConfirmed && canAppendSources }
    var canImportFromLibrary: Bool {
        migrationTargetConfirmed && settings.direction != .androidToAndroid && settings.direction != .honorToGoogle
    }
    var importScopeDescription: String {
        switch settings.direction {
        case .toApple: return "本地 JPEG / HEIC 实况、受支持的 HDR 与连拍；普通静态照片可在下一步仅处理时间或原样导出。相册来源按可用原始资源检查。"
        case .toAndroid: return "导入完整 Apple 实况照片（图片及同位置 MOV），或从相册选择实况；静态 HDR 按实际已支持能力处理。"
        case .androidToAndroid: return "仅支持已验证的 Google Motion Photo JPEG → 荣耀；从本地文件导入，不支持 HEIC 或相册来源。"
        case .honorToGoogle: return "仅支持已识别的荣耀实况 JPEG → Google；从本地文件导入，不支持 HEIC 或相册来源。"
        }
    }
    var migrationTarget: MigrationTargetPreset { MigrationTargetPreset.current(settings) }
    func selectMigrationTarget(_ target: MigrationTargetPreset) {
        guard canSwitchDirection else { return }
        migrationTargetConfirmed = true
        reviewedMigration = nil
        updateSettings { $0.direction = target.direction; $0.vendor = target.vendor }
    }
    var isTimeOnlyWorkspace: Bool {
        guard settings.photoTimeRepair == true, settings.direction == .toApple,
              (settings.liveConversion == false || !availableLive || settings.exportMode != .auxiliaryOnly), !migrationScopeItems.isEmpty else { return false }
        return migrationScopeItems.allSatisfy {
            sourceOrigins[$0.id] == nil && $0.row.confirmedStatic && !$0.isStaticHDR && !$0.isMotion && $0.row.burst == nil
        }
    }
    var canReviewMigration: Bool {
        migrationTargetConfirmed && scanComplete && !isBusy && !sharing &&
            (!hasExplicitSelection || !selectedIDs.isEmpty) && !items.isEmpty
    }
    var migrationScopeItems: [PhotoQueueItem] {
        if let cached = plan.scope { return cached }
        let value = items.filter { (hasExplicitSelection ? selectedIDs.contains($0.id) : category($0) != .converted) }
        plan.scope = value
        return value
    }
    func timeOriginalFilename(_ item: PhotoQueueItem) -> String { sourceOrigins[item.id]?.filename ?? item.name }
    func isTimeRepairCandidate(_ item: PhotoQueueItem) -> Bool {
        if let cached = plan.timeCandidates[item.id] { return cached }
        let value = computeTimeRepairCandidate(item)
        plan.timeCandidates[item.id] = value
        return value
    }
    private func computeTimeRepairCandidate(_ item: PhotoQueueItem) -> Bool {
        sourceOrigins[item.id] == nil && settings.photoTimeRepair == true && (settings.liveConversion == false || !availableLive || settings.exportMode != .auxiliaryOnly) && item.row.confirmedStatic && item.row.burst == nil &&
            item.row.captureTimeMissing == true && !item.isMotion &&
            (settings.photoTimeSynthetic == true || inferredTime(item,zone:TimeZone(identifier:settings.photoTimeZone ?? "") ?? .current) != nil)
    }
    var migrationReadyItems: [PhotoQueueItem] {
        if let cached = plan.ready { return cached }
        let value = migrationScopeItems.filter { isMigrationReady($0) }
        plan.ready = value
        return value
    }
    func isMigrationReady(_ item: PhotoQueueItem) -> Bool {
        if let cached = plan.readiness[item.id] { return cached }
        let value = computeMigrationReady(item)
        plan.readiness[item.id] = value
        return value
    }
    private func computeMigrationReady(_ item: PhotoQueueItem) -> Bool {
            if actionBlockingReason(item) != nil { return false }
            if settings.photoTimeRepair == true && settings.direction != .toApple && item.isMotion && item.row.captureTimeMissing == true { return false }
            guard isTimeRepairCandidate(item) || item.isConvertible && category(item) == .ready else { return false }
            if let group = burstGroup(containing:item.id) {
                return burstBlockingReason(group) == nil
            }
            return true
    }
    var availableLive: Bool {
        if let cached = plan.availableLive { return cached }
        let value = migrationScopeItems.contains { $0.isMotion && $0.row.burst == nil }
        plan.availableLive = value
        return value
    }
    var availableBurst: Bool { settings.direction == .toApple && migrationScopeItems.contains { $0.row.burst?.supported == true } }
    var availableHonorEHDR: Bool { settings.privateHDRExperimentAvailable && migrationScopeItems.contains { $0.isConvertible && $0.hdr == "荣耀私有 HDR" && $0.row.privateHDRSupported == true } }
    var availableHDR: Bool { settings.privateHDRExperimentAvailable && migrationScopeItems.contains { $0.isConvertible && ($0.isStaticHDR || $0.hdr.contains("HDR")) && $0.hdr != "荣耀私有 HDR" } }
    var availableTime: Bool { migrationScopeItems.contains { ($0.row.confirmedStatic && !$0.isStaticHDR && !$0.isMotion && $0.row.burst == nil) || isMigrationReady($0) } }
    var availableMetadataTime: Bool { settings.direction == .toApple || migrationScopeItems.contains { !$0.isMotion && $0.row.burst == nil } }
    func actionBlockingReason(_ item: PhotoQueueItem) -> String? {
        if plan.blocking == nil {
            let value = Self.coreActionBlockingReasons(items, settings: settings, availableLive: availableLive)
            plan.blocking = Dictionary(zip(items.map(\.id), value), uniquingKeysWith: { first, _ in first })
        }
        if let reason = plan.blocking?[item.id] { return reason }
        return Self.coreActionBlockingReasons([item], settings: settings, availableLive: availableLive)[0]
    }
    /// Shared Rust decision (`action-blocking-reason`,
    /// core/src/engine/decisions/workspace.rs), one bridge call for all items.
    static func coreActionBlockingReasons(_ items: [PhotoQueueItem], settings: ConversionSettings, availableLive: Bool) -> [String?] {
        guard !items.isEmpty else { return [] }
        var options: [String:Any] = ["legacy_hdr":settings.legacyHDR,"honor_ehdr":settings.honorEHDR ?? false,"direction":settings.direction.rawValue,
            "container":settings.container.rawValue,"export_mode":settings.exportMode.rawValue,
            "track":settings.track.rawValue,"available_live":availableLive]
        if let value = settings.burstConversion { options["burst_conversion"] = value }
        if let value = settings.liveConversion { options["live_conversion"] = value }
        let rows: [[String:Any]] = items.map { item in
            var v: [String:Any] = ["hdr":item.hdr,"motion":item.isMotion,"has_burst":item.row.burst != nil,
                "static":item.row.confirmedStatic,"extension":item.source.pathExtension.lowercased(),
                "custom_cover":settings.coverIndex(for:item.source) != nil]
            if let kind = item.row.hdrKind { v["hdr_kind"] = kind }
            if let value = item.row.privateHDRSupported { v["private_hdr_supported"] = value }
            if let value = item.row.privateHDRReason { v["private_hdr_reason"] = value }
            return v
        }
        do {
            let reply = try RustCore.engine(["mode":"action-blocking-reason","settings":options,"items":rows])
            guard let reasons = reply["reasons"] as? [Any], reasons.count == items.count else { throw Failure("Rust engine: invalid blocking reasons") }
            return reasons.map { $0 as? String }
        } catch {
            return items.map { _ in "无法判断是否可以转换：" + error.localizedDescription }
        }
    }
    func previewRisk(_ item: PhotoQueueItem) -> Bool {
        isMigrationReady(item) && (settings.photoTimeRepair == true
            || settings.legacyHDR && item.hdr.contains("HDR") && item.hdr != "荣耀私有 HDR"
            || item.hdr == "荣耀私有 HDR" && (settings.honorEHDREnabled || item.row.privateHDRSupported != true))
    }
    func anticipatedStatus(_ item: PhotoQueueItem) -> String {
        if let reason = actionBlockingReason(item) { return "不会转换：" + reason }
        if previewRisk(item) { return item.hdr == "荣耀私有 HDR" && item.row.privateHDRSupported != true ? "部分可执行：HDR 不可转换" : "可能失败，需执行校验" }

        if isMigrationReady(item) { return "预计可执行" }
        if isTimeOnlyWorkspace && item.row.captureTimeMissing == false { return "已有时间，无需补缺" }
        if category(item) == .manual { return "需确认封面" }
        if category(item) == .converted { return "已有有效结果" }
        if unconvertedExport != .none { return "预计原样输出" }
        return "本轮不转换"
    }
    func expectedResources(_ item: PhotoQueueItem) -> String {
        if !isMigrationReady(item) {
            return unconvertedExport != .none ? "预计按完整原资源输出；仍需检查必要资源是否可读。" : "不生成转换成片；原因见本次计划。"
        }
        if isTimeRepairCandidate(item) { return "预计输出：补缺时间的静态照片副本，保持原格式" }
        if item.isMotion { return "预计输出：目标动态格式与必要配对资源" }
        if item.row.burst != nil { return "预计输出：所选连拍成员与组资源" }
        return "预计输出：静态 HDR 单图，不生成实况视频"
    }
    func anticipatedTime(_ item: PhotoQueueItem) -> String? {
        guard settings.photoTimeRepair == true, item.row.captureTimeMissing == true else { return nil }
        let zone = TimeZone(identifier:settings.photoTimeZone ?? "") ?? .current
        if let inferred = inferredTime(item,zone:zone) {
            let origin = inferred.source == .unixTimestamp ? "Unix 时间" : "文件名候选，待核对"
            return "预计时间：" + PhotoTimeRepair.formatter(zone:zone).string(from:inferred.date) + " · " + origin + " · " + zone.identifier
        }
        return settings.photoTimeSynthetic == true ? "按冻结基准与原文件名顺序生成合成时间，非真实拍摄时间。" : "没有可靠时间，保留原元数据，不计为补缺成功。"
    }
    var migrationUnconvertedItems: [PhotoQueueItem] {
        let ready = Set(migrationReadyItems.map(\.id))
        return migrationScopeItems.filter { !ready.contains($0.id) && category($0) != .converted }
    }
    func visibleMigrationItems(in scope: PhotoQueueScope) -> [PhotoQueueItem] {
        if let cached = plan.visible[scope] { return cached }
        let value = items.filter { item in
            scope.includes(category:category(item)) && migrationFeatureFilters.allSatisfy { $0.includes(item) } &&
            (migrationSearch.isEmpty || (item.name + " " + item.relative + " " + item.manufacturer).localizedCaseInsensitiveContains(migrationSearch)) &&
            (migrationSource.map { path in item.id == path || item.id.hasPrefix(path.hasSuffix("/") ? path : path + "/") } ?? true)
        }
        plan.visible[scope] = value
        return value
    }
    var migrationFilterKey: String {
        migrationFeatureFilters.map(\.rawValue).sorted().joined(separator:",") + "|" + (migrationSource ?? "") + "|" + migrationSearch
    }
    var hiddenMigrationSelectionCount: Int {
        selectedIDs.subtracting(visibleMigrationItems(in:queueScope).map(\.id)).count
    }
    func migrationPlanSummary(_ item: PhotoQueueItem) -> String {
        if let reason = actionBlockingReason(item) { return reason }
        if displayState(item) == .copied { return "照片已按原资源输出，未计为转换。已有已校验结果，本轮不重复处理。" }
        if category(item) == .converted { return "已有已校验结果；不作为本次新转换" }
        if sourceOrigins[item.id] != nil && !item.isMotion && item.row.burst == nil {
            return "系统照片图库中的静态图片当前不转换或原样导出；可先将原件保存到文件，再添加该文件。"
        }
        if let frame = item.row.burst {
            if !frame.supported { return frame.reason }
            if let group = burstGroup(containing:item.id) {
                if let reason = burstBlockingReason(group) { return reason }
                return burstChoice(group).independent ? "原样输出所选独立照片，不写连拍标记" : "连拍标记转换 · 保留现有原序号与全部所选帧；允许缺帧，不猜原总数"
            }
        }
        if category(item) == .manual { return "需人工确认动态封面；未确认可在本轮跳过，原静态图不变" }
        if isTimeRepairCandidate(item) {
            return "PhotoTime：只补全输出副本的缺失拍摄时间，保留原编码与其他特性；没有可靠日期且未选合成排序时间时不写拍摄时间。"
        }
        if settings.photoTimeRepair == true && settings.direction != .toApple && item.isMotion && item.row.captureTimeMissing == true {
            return "时间写入尚不支持当前目标动态容器的安全重封装；请关闭补缺选项或更改路线，不会静默拆为静态图。"
        }
        if !item.isConvertible || category(item) == .inspect { return item.detail.isEmpty ? "当前不能转换；可选择原样导出，不承诺目标兼容" : item.detail }
        if !item.isMotion { return "静态 HDR：独立单图处理；没有视频、封面或实况配对" }
        var parts = [settings.direction == .toApple ? "实况转换为 Apple 配对资源" : "实况转换为目标动态格式", "保留动态、声音与可信封面"]
        if item.hdr == "荣耀私有 HDR" {
            if item.row.privateHDRSupported == true {
                parts.append(settings.honorEHDREnabled
                    ? "荣耀 EHDR（实验性）已启用：将按双轨道无损转为标准 Ultra HDR"
                    : "荣耀 EHDR（实验性）未启用：仅执行实况封装，原样保留私有 EHDR 扩展")
            } else {
                parts.append("荣耀私有 HDR 不在已标定配置内：原样保留私有扩展，不阻断实况转换")
            }
        } else if item.hdr.localizedCaseInsensitiveContains("HDR") {
            parts.append(settings.privateHDRExperimentEnabled
                ? "HDR 按实际能力处理；旧版及实验性私有 HDR 转换已启用，无法处理时记录忽略原因，不阻断其他已支持步骤"
                : "HDR 按标准兼容路径处理；其他旧版及实验性私有 HDR 转换未启用或不适用于当前输出")
        }
        if settings.coverIndex(for:item.source) != nil { parts.append("自选高清封面为 JPEG，不保留原封面的 HDR") }
        return parts.joined(separator:"；")
    }
    var canApproveMigration: Bool {
        canReviewMigration && outputIsChosen &&
            (unconvertedExport != .separateLocation || unconvertedOutput != nil) &&
            (!migrationReadyItems.isEmpty || unconvertedExport != .none && !migrationUnconvertedItems.isEmpty)
    }
    func approveMigrationReview() {
        guard canApproveMigration else { return }
        let ready = migrationReadyItems
        let originals = unconvertedExport == .none ? [] : migrationUnconvertedItems
        let tracked = ready + originals
        resultScopeIDs = Set(tracked.map(\.id))
        for index in items.indices where resultScopeIDs?.contains(items[index].id) == true {
            items[index].originalDelivery = nil; items[index].originalExportState = nil; items[index].originalExportOutput = nil
        }
        let versions = Dictionary(tracked.compactMap { item in item.row.version.map { (item.id,$0) } },uniquingKeysWith:{ first,_ in first })
        reviewedMigration = MigrationReviewSnapshot(settings:settings,readyIDs:Set(ready.map(\.id)),originalRows:originals.map(\.row),
            choice:unconvertedExport,originalsOutput:unconvertedOutput,versions:versions,followsResults:queueScope == .ready)
        migrationReviewPresented = false
    }
    func validateReviewedMigration(_ review: MigrationReviewSnapshot) -> Bool {
        guard review.settings == settings, !isBusy, !sharing else { return false }
        let changed = Set(review.versions.compactMap { SourceVersion.read(URL(fileURLWithPath:$0.key)) == $0.value ? nil : $0.key })
        guard changed.isEmpty else {
            invalidateCoverSelections(changed); notice = "本轮来源发生变化，请重新检查迁移计划"; return false
        }
        return true
    }
    func startReviewedMigration(_ review: MigrationReviewSnapshot, outputOverride: URL?) {
        guard validateReviewedMigration(review), !review.readyIDs.isEmpty else { return }
        migrationOriginalRows = review.originalRows
        launchConversion(outputOverride:outputOverride,following:review.followsResults,targetIDs:review.readyIDs)
    }
    func setUnconvertedOutput(_ url: URL) {
        guard !isBusy, !sharing else { return }
        do { try CoreInputSelection.validateOutput(sources:sources,output:url); unconvertedOutput = NativeBatch.normalized(url) }
        catch { errorMessage = error.localizedDescription }
    }
    func recordOriginalExport(_ data: Data?) {
        guard let data = data, let report = try? JSONSerialization.jsonObject(with:data) as? [String:Any],
              let files = report["files"] as? [[String:Any]] else { return }
        for entry in files {
            var sources = Set(entry["sources"] as? [String] ?? [])
            if let source = entry["source"] as? String { sources.insert(source) }
            let status = entry["status"] as? String ?? "未完成"
            let title = ["copied":"已生成副本","resumed":"已校验复用","skipped":"已跳过","failed":"失败"][status] ?? status
            for index in items.indices where sources.contains(items[index].id) {
                items[index].originalDelivery = "原样导出：" + title + (entry["detail"].flatMap { $0 as? String }.map { " · " + $0 } ?? "")
                items[index].originalExportState = ["copied","resumed"].contains(status) ? .copied : PhotoState(rawValue:status)
                items[index].originalExportOutput = entry["output"] as? String
            }
        }
    }
    func awaitingExportDecision(_ waiting: Bool) {
        guard phase == .delivering || phase == .awaitingDecision else { return }
        phase = waiting ? .awaitingDecision : .delivering
        status = waiting ? "等待处理已有导出" : "正在导出完整文件…"
    }
}
