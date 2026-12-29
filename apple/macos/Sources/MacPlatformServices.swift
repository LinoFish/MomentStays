import AppKit
import SwiftUI
import UniformTypeIdentifiers
import Photos
import Combine

// macOS-only ownership of windows, permissions, imported temporary originals and
// native dialogs. Shared views/models only see WorkspaceActions and callbacks.
final class MacPlatformServices: NSObject {
    let model: WorkspaceModel
    weak var window: NSWindow?
    private var libraryPicker: PhotosLibraryPicker?
    private var ownedPhotoCopies: [URL] = []
    private var reportWindow: NSWindow?
    private var outputAlert: NSAlert?
    private var batchDecision: ExistingOutputDecision?
    private var dropRequest = UUID()
    private let deliveryStore = DeliveryStore()
    private let sharingService = SystemSharingService()
    private var activeTask: DeliveryTask?
    private var pendingDelivery: [String:Any]?
    private var consumingMigration = false
    private var pendingSources: [URL] = []
    private var sessionTask: DeliveryTask?
    private var historySelection: DeliveryTaskSummary?
    private var lastTask: DeliveryTask? {
        didSet {
            if let task = lastTask, task.recordHistory == false {
                if let prior = sessionTask, prior.id != task.id { deliveryStore.removeTransientTask(prior) }
                sessionTask = task
            }
            refreshRecentAvailability()
        }
    }

    private func refreshRecentAvailability(_ summaries: [DeliveryTaskSummary]? = nil) {
        let output = lastTask?.output ?? historySelection?.output
        model.recentOutput = output.map { URL(fileURLWithPath: $0) }
        model.resultExportAvailable = lastTask?.results.isEmpty == false || sessionTask?.results.isEmpty == false
            || (summaries ?? deliveryStore.summaries()).contains { $0.hasResults }
    }
    private var origins: [String: LibraryOrigin] = [:]
    private var monitoredScope: LibraryScope?
    private var libraryMonitor: PhotoLibraryMonitor?
    private var lastScope: LibraryScope?
    private var pendingAssets: [String: PHAsset] = [:]
    private var monitoredBatch: MacPlatformServices?
    private var batchObservation: AnyCancellable?
    private var libraryReader: PhotoLibraryService?
    private var readerToken: StopToken?
    private var albumSelectionPending = false
    private var subscriptions: Set<AnyCancellable> = []

    init(model: WorkspaceModel, loadRecentTasks: Bool = true) {
        self.model = model
        super.init()
        model.prepareConversion = { [weak self] settings, output in
            guard let self = self else { throw Failure("窗口已关闭") }
            var task = DeliveryTask(settings:settings,output:output.path)
            var fields = self.pendingDelivery ?? [:]
            fields["record_history"] = DeliveryStore.recordsNewTasks
            self.pendingDelivery = nil
            try self.deliveryStore.deliver(&task,action:"initialize",fields:fields)
            self.activeTask = task; self.model.deliverySummary = ""; self.model.shareReady = false
            return URL(fileURLWithPath:task.output)
        }
        model.onConversionFinished = { [weak self] outcome, settings in self?.converted(outcome, settings: settings) }
        model.$phase.receive(on: DispatchQueue.main).sink { [weak self] phase in
            if !phase.isBusy {
                if let self = self, self.model.phase == phase, phase == .failed || phase == .stopped,
                   let abandoned = self.activeTask {
                    self.activeTask = nil
                    self.deliveryStore.removeTransientTask(abandoned)
                }
                self?.drainLibraryUpdates()
            }
        }.store(in: &subscriptions)
        NotificationCenter.default.publisher(for: NSWindow.didEndSheetNotification).receive(on: DispatchQueue.main).sink { [weak self] notification in
            guard let self = self, let window = notification.object as? NSWindow, window === self.window else { return }
            self.consumeMigration()
            self.drainLibraryUpdates()
        }.store(in: &subscriptions)
        model.$settings.map(\.direction).removeDuplicates().receive(on: DispatchQueue.main).sink { [weak self] direction in
            if let self = self, let scope = self.lastScope, scope.direction != direction { self.stopMonitoring() }
        }.store(in: &subscriptions)
        model.$output.receive(on: DispatchQueue.main).sink { [weak self] _ in self?.drainLibraryUpdates() }.store(in: &subscriptions)
        model.$settings.receive(on: DispatchQueue.main).sink { [weak self] _ in self?.drainLibraryUpdates() }.store(in: &subscriptions)
        model.$reviewedMigration.receive(on: DispatchQueue.main).sink { [weak self] _ in self?.consumeMigration() }.store(in:&subscriptions)
        model.$migrationTargetConfirmed.removeDuplicates().receive(on:DispatchQueue.main).sink { [weak self] confirmed in
            guard confirmed, let self = self, !self.pendingSources.isEmpty else { return }
            let urls = self.pendingSources; self.pendingSources = []
            self.openSources(urls)
        }.store(in:&subscriptions)
        if loadRecentTasks {
            DispatchQueue.global(qos: .utility).async { [deliveryStore] in deliveryStore.reclaimExpiredScratch() }
            let summaries = deliveryStore.summaries()
            historySelection = summaries.first { $0.hasRecord }
            refreshRecentAvailability(summaries)
            model.recentTasksAvailable = historySelection != nil
            model.shareReady = historySelection?.canShare == true
        }
        model.presentExistingOutput = { [weak self] source, target, reply in
            guard let self = self else { reply(.cancel); return }
            self.presentExistingOutput(source: source, target: target, reply: reply)
        }
        model.cancelPlatformActivity = { [weak self] in self?.cancelPendingActivity() }
    }

    var actions: WorkspaceActions {
        WorkspaceActions(chooseSources: { [weak self] in self?.chooseSources() },
            chooseFolder: { [weak self] in self?.chooseSources(foldersOnly:true) },
            clearSources: { [weak self] in self?.clearSources() },
            chooseOutput: { [weak self] in self?.chooseOutput() },
            chooseDestination: { [weak self] destination in self?.chooseDestination(destination) },
            importPhotos: { [weak self] in self?.importPhotos() },
            start: { [weak self] in self?.start() },
            openOutput: { [weak self] in self?.openOutput() },
            showReport: { [weak self] in self?.showReport() },
            reveal: { NSWorkspace.shared.activateFileViewerSelecting([$0]) },
            copy: { NSPasteboard.general.clearContents(); NSPasteboard.general.setString($0, forType: .string) },
            acceptDrop: { [weak self] providers, output in self?.acceptDrop(providers, output: output) ?? false },
            shareResults: { [weak self] in self?.shareResults() },
            exportResults: { [weak self] in self?.exportResults() },
            chooseUnconvertedOutput: { [weak self] in self?.chooseUnconvertedOutput() },
            recentResults: { [weak self] in self?.showRecentTasks() },
            toggleLibraryMonitoring: { [weak self] in self?.stopMonitoring() })
    }

    func openSources(_ urls: [URL]) {
        guard model.canAppendSources else { return }
        guard model.migrationTargetConfirmed else {
            pendingSources = Array(Set(pendingSources + urls))
            model.workspaceStep = .direction
            return
        }
        stopMonitoring(); model.librarySummary = ""
        model.appendSources(urls)
        model.workspaceStep = .importPhotos
    }

    func clearSources() {
        guard !model.isBusy, !model.sharing else { return }
        dropRequest = UUID(); stopMonitoring(); origins = [:]; lastScope = nil
        pendingSources = []
        model.clearSources()
        purgeUnreferencedPhotoCopies()
    }

    // Library originals are read into private temp folders. Once the list is
    // cleared they are no longer needed, except by a recorded original export
    // that can still be continued from Recent Results in this session.
    private func purgeUnreferencedPhotoCopies() {
        guard !ownedPhotoCopies.isEmpty else { return }
        let tasks = deliveryStore.tasks() + (sessionTask.map { [$0] } ?? [])
        let requests = tasks.flatMap { task in
            [task.originalExport?.request, task.originalStaging?.request].compactMap { $0 }.map {
                String(decoding:$0,as:UTF8.self).replacingOccurrences(of:"\\/",with:"/")
            }
        }
        ownedPhotoCopies = ownedPhotoCopies.filter { root in
            let prefix = root.path.hasSuffix("/") ? root.path : root.path + "/"
            if requests.contains(where:{ $0.contains(prefix) }) { return true }
            try? FileManager.default.removeItem(at:root)
            return false
        }
    }

    func chooseSources(foldersOnly: Bool = false) {
        guard model.migrationTargetConfirmed else { model.workspaceStep = .direction; return }
        guard model.canImportSources, let window = window, window.attachedSheet == nil else { return }
        let panel = NSOpenPanel()
        panel.title = AppText.text(foldersOnly ? "从文件夹导入" : model.settings.direction == .toAndroid ? "选择含完整实况配对的图片或文件夹" : "选择照片或来源文件夹")
        panel.canChooseDirectories = true; panel.canChooseFiles = !foldersOnly; panel.allowsMultipleSelection = true
        let extensions = model.settings.direction == .androidToAndroid || model.settings.direction == .honorToGoogle ? ["jpg","jpeg"] : ["jpg","jpeg","heic","heif"]
        panel.allowedContentTypes = extensions.compactMap { UTType(filenameExtension:$0) }
        panel.prompt = AppText.text("选择并扫描")
        panel.beginSheetModal(for: window) { [weak self] response in
            guard response == .OK else { return }
            self?.stopMonitoring(); self?.model.librarySummary = ""
            self?.model.appendSources(panel.urls)
            self?.model.workspaceStep = .importPhotos
        }
    }

    // Output controls live in the inspector or its SwiftUI sheet. Attach their
    // native dialogs to that sheet when present, instead of silently rejecting
    // every request just because the main window already has a settings sheet.
    private var settingsDialogParent: NSWindow? {
        guard let window = window else { return nil }
        if let sheet = window.attachedSheet {
            guard model.migrationReviewPresented, sheet.attachedSheet == nil else { return nil }
            return sheet
        }
        return window
    }

    func chooseOutput() {
        let target: OutputDestination = model.settings.destination == .folderAndShare ? .folderAndShare : .folder
        chooseDestination(target)
    }

    func importPhotos() {
        guard model.migrationTargetConfirmed else { model.workspaceStep = .direction; return }
        guard model.settings.direction != .androidToAndroid && model.settings.direction != .honorToGoogle else { return }
        guard let window = window, window.attachedSheet == nil, let id = model.beginLibraryImport() else { return }
        dropRequest = UUID(); stopMonitoring()
        let direction = model.settings.direction
        let picker = PhotosLibraryPicker(direction: direction, version: model.settings.libraryVersion, store: deliveryStore) { [weak self] urls, error in
            guard let self = self else { return }
            let picker = self.libraryPicker
            self.libraryPicker = nil
            // Stopping the picker mid-read still hands the already read originals to the
            // model with their library origins; keep this map in step with the queue so
            // delivery keys, original-export source kinds and Photos metadata agree.
            if error == nil, !urls.isEmpty { self.origins.merge(picker?.origins ?? [:],uniquingKeysWith:{ _,new in new }) }
            self.lastScope = picker?.selectedScope
            self.model.librarySummary = picker?.summary ?? ""
            if let first = urls.first { self.ownedPhotoCopies.append(first.deletingLastPathComponent().deletingLastPathComponent()) }
            let output = FileManager.default.urls(for: .picturesDirectory, in: .userDomainMask).first!.appendingPathComponent("MomentStays Exports")
            self.model.finishLibraryImport(id: id, urls: urls, error: error, output: output, direction: direction, origins:picker?.origins ?? [:])
            if picker?.wantsMonitoring == true, picker?.wasCancelled == false, error == nil, let scope = self.lastScope {
                self.startMonitoring(scope)
            }
        }
        picker.onProgress = { [weak self] message in self?.model.updateLibraryStatus(message) }
        libraryPicker = picker; picker.present(window)
    }

    func start() {
        guard window?.attachedSheet == nil, !model.sharing else { return }
        guard model.workspaceStep == .preview else {
            if model.canReviewMigration { model.workspaceStep = .preview }
            return
        }
        model.approveMigrationReview()
        if model.reviewedMigration != nil { model.workspaceStep = .results }
    }

    // Library monitoring promises automatic conversion. The five-step start()
    // only advances one step outside the preview, so enter the preview and approve
    // it here; an unconfirmed output location still stops at the preview step.
    private func startMonitoredConversion() {
        guard window?.attachedSheet == nil, !model.sharing, model.canReviewMigration else { return }
        model.workspaceStep = .preview
        start()
    }

    private func consumeMigration() {
        guard !consumingMigration, let review = model.reviewedMigration,
              window?.attachedSheet == nil, !model.isBusy, !model.sharing else { return }
        consumingMigration = true
        model.reviewedMigration = nil
        defer { consumingMigration = false }
        guard model.validateReviewedMigration(review) else { model.recoverFromUnstartedReview(); return }
        batchDecision = nil
        do {
            var fields: [String:Any] = ["choice":review.choice.rawValue,"originals_only":review.readyIDs.isEmpty,
                                       "record_history":DeliveryStore.recordsNewTasks]
            if review.choice != .none {
                let candidates = model.items.filter { review.readyIDs.contains($0.id) }.map(\.row) + review.originalRows
                fields["originals"] = FileExportRequest.originals(candidates,direction:review.settings.direction,
                    photos:Set(origins.keys),origins:origins,exportDataFiles:review.settings.exportDataFiles)
                fields["original_output"] = review.originalsOutput?.path
            }
            if !review.readyIDs.isEmpty {
                pendingDelivery = fields
                model.startReviewedMigration(review,outputOverride:model.output ?? deliveryStore.root)
                pendingDelivery = nil
                if !model.isBusy { model.recoverFromUnstartedReview() }
            } else {
                var task = DeliveryTask(settings:review.settings,output:model.output?.path ?? deliveryStore.root.path)
                try deliveryStore.deliver(&task,action:"initialize",fields:fields)
                finishTaskFiles(task)
            }
        } catch { pendingDelivery = nil; model.errorMessage = error.localizedDescription; model.recoverFromUnstartedReview() }
    }

    func chooseUnconvertedOutput() {
        guard !model.isBusy, !model.sharing, let parent = settingsDialogParent else { return }
        let panel = NSOpenPanel(); panel.title = AppText.text("选择未转换照片的导出位置"); panel.prompt = AppText.text("选择")
        panel.canChooseDirectories = true; panel.canChooseFiles = false; panel.canCreateDirectories = true
        panel.directoryURL = model.unconvertedOutput
        panel.beginSheetModal(for:parent) { [weak self] response in
            if response == .OK, let url = panel.url { self?.model.setUnconvertedOutput(url) }
        }
    }

    private func converted(_ outcome: BatchOutcome, settings: ConversionSettings) {
        guard var task = activeTask else { return }; activeTask = nil
        task.settings = settings
        let capturedOrigins = origins
        let token = model.beginDelivery("正在校验和保存交付记录…")
        DispatchQueue.global(qos:.userInitiated).async {
            let result = Result {
                let fields = try DeliveryStore.outcomeFields(outcome,settings:settings,origins:capturedOrigins)
                try self.deliveryStore.deliver(&task,action:"finish-batch",fields:fields)
            }
            DispatchQueue.main.async {
                switch result {
                case .failure(let error): self.model.finishDelivery("转换结果保留，但交付准备失败",error:error)
                case .success: self.finishTaskFiles(task,cancelled:token.isCancelled || outcome.cancelled)
                }
            }
        }
    }

    private func finishTaskFiles(_ initial: DeliveryTask, cancelled: Bool = false, retryFolder: Bool = false) {
        let token = model.beginDelivery("正在处理原样导出与任务记录…")
        let monitoredScope = self.monitoredScope
        if cancelled { token.cancel() }
        DispatchQueue.global(qos:.userInitiated).async {
            var task = initial
            let save = Result { try self.runDelivery(&task,action:retryFolder ? "retry-original-export" : "deliver",token:token) }
            if case .success = save, !retryFolder, let scope = monitoredScope {
                let completed = task.results.compactMap { file in
                    file.origin.map { (id: $0.assetID, version: $0.version) }
                }
                try? self.deliveryStore.inspectedBatch(completed, scope: scope.key)
            }
            DispatchQueue.main.async {
                self.lastTask = task; self.model.recentTasksAvailable = task.hasRecord || self.model.recentTasksAvailable
                self.model.shareReady = task.canShare
                self.model.recordOriginalExport(task.originalExport?.report ?? (task.settings.destination.importsPhotos ? nil : task.originalStaging?.report))
                switch save {
                case .failure(let error): self.model.finishDelivery("文件保留，但任务记录保存失败",error:error)
                case .success:
                    let view = task.deliveryView
                    self.model.finishDelivery(view["summary"] as? String ?? "",error:task.preparationError.map { Failure($0) },deliveryFailures:view["failed"] as? Int ?? 0)
                    guard !retryFolder, !token.isCancelled else { return }
                    switch view["automatic"] as? String {
                    case "photos": self.importTask(task)
                    case "share": self.shareTask(task)
                    default: break
                    }
                }
            }
        }
    }

    private func runDelivery(_ task: inout DeliveryTask, action: String, fields: [String:Any] = [:], token: StopToken) throws {
        try deliveryStore.deliver(&task,action:action,fields:fields,token:token,progress:{ update in
            DispatchQueue.main.async { self.model.deliveryProgress("导出 \(update.index) / \(update.total) · " + update.relative) }
        },existing:{ source,target in
            let latch = OutputDecisionLatch()
            DispatchQueue.main.async {
                guard !token.isCancelled else { latch.resolve(.cancel); return }
                self.model.awaitingExportDecision(true)
                self.presentExistingOutput(source:source,target:target) { decision in
                    self.model.awaitingExportDecision(false); latch.resolve(decision)
                }
            }
            return latch.wait(token:token)
        })
    }

    private func latestExportableTask() -> DeliveryTask? {
        if let task = lastTask, !task.results.isEmpty { return task }
        for summary in recentTasks() where summary.hasResults {
            if let task = taskDetail(summary.id), !task.results.isEmpty { return task }
        }
        return nil
    }

    func exportResults(_ selected: DeliveryTask? = nil) {
        guard !model.isBusy, !model.sharing, let window = window, window.attachedSheet == nil,
              let task = selected ?? latestExportableTask(), !task.results.isEmpty else { return }
        let panel = NSOpenPanel(); panel.title = AppText.text("导出完整转换结果"); panel.prompt = AppText.text("导出到此位置")
        panel.canChooseDirectories = true; panel.canChooseFiles = false; panel.canCreateDirectories = true
        panel.beginSheetModal(for:window) { [weak self] response in
            guard let self = self, response == .OK, let output = panel.url else { return }
            do {
                try CoreInputSelection.validateOutput(sources:self.model.sources,output:output)
                self.runResultExport(task,output:output)
            } catch { self.model.errorMessage = error.localizedDescription }
        }
    }

    private func runResultExport(_ initial: DeliveryTask, output: URL) {
        batchDecision = nil
        let token = model.beginDelivery("正在校验完整转换结果…")
        let fields: [String:Any] = ["output":output.path,"export_data_files":model.settings.exportDataFiles]
        DispatchQueue.global(qos:.userInitiated).async {
            var task = initial
            let save = Result { try self.runDelivery(&task,action:"export-results",fields:fields,token:token) }
            DispatchQueue.main.async {
                self.lastTask = task
                switch save {
                case .failure(let error): self.model.finishDelivery("文件保留，导出记录保存失败",error:error)
                case .success:
                    let record = task.resultExport
                    self.model.finishDelivery((record?.summary ?? "") + (record?.detail.map { "；" + $0 } ?? ""))
                }
            }
        }
    }

    private func importTask(_ task: DeliveryTask, retry: Bool = false) {
        guard !model.isBusy, !model.sharing else { return }
        let token = model.beginDelivery("正在准备写入相册…")
        PhotoLibraryService.authorize { [weak self] result in
            guard let self = self else { return }
            switch result {
            case .failure(let error): self.model.finishDelivery("未导入；转换文件保留", error: error)
            case .success:
                if token.isCancelled { self.model.finishDelivery("入册已停止；文件保留"); return }
                let service = PhotoLibraryService(); self.libraryReader = service
                DispatchQueue.global(qos: .userInitiated).async {
                    var task = task
                    let result = Result {
                        if retry { try self.runDelivery(&task,action:"retry-staging",token:token) }
                        return try service.importResults(&task, store: self.deliveryStore, token: token) { message in
                            DispatchQueue.main.async { self.model.deliveryProgress(message) }
                        }
                    }
                    DispatchQueue.main.async {
                        self.libraryReader = nil; self.lastTask = task
                        switch result {
                        case .success(let summary):
                            if task.originalExport == nil { self.model.recordOriginalExport(task.libraryOriginalReport) }
                            self.model.finishDelivery(summary + (task.originalExport.map { "；" + $0.summary } ?? ""),
                                error:task.preparationError.map { Failure($0) },deliveryFailures:service.deliveryFailures)
                        case .failure(let error): self.model.finishDelivery("入册未完成；可在最近结果中重试", error: error)
                        }
                    }
                }
            }
        }
    }

    func shareResults() {
        guard let task = lastTask ?? historySelection.flatMap({ taskDetail($0.id) }), task.canShare else { return }
        shareTask(task, retry:true)
    }

    private func shareTask(_ initial: DeliveryTask, retry: Bool = false) {
        guard !model.isBusy, !model.sharing, let window = window, window.attachedSheet == nil else { return }
        let staging: URL
        do { staging = try deliveryStore.newShareDirectory() }
        catch { model.errorMessage = error.localizedDescription; return }
        let token = model.beginDelivery("正在准备完整文件共享…")
        DispatchQueue.global(qos: .userInitiated).async {
            var task = initial
            let result = Result {
                if retry { try self.runDelivery(&task,action:"retry-staging",token:token) }
                return try self.deliveryStore.stageShare(&task, token: token, scratch: staging)
            }
            DispatchQueue.main.async {
                self.lastTask = task
                if token.isCancelled {
                    try? FileManager.default.removeItem(at: staging)
                    self.model.finishDelivery("共享准备已停止；文件保留")
                    return
                }
                switch result {
                case .failure(let error):
                    try? FileManager.default.removeItem(at: staging)
                    self.model.finishDelivery("未共享；文件保留",error:error)
                case .success(let urls):
                    self.model.finishDelivery("文件已就绪；请在系统菜单中选择共享应用",
                        error:task.preparationError.map { Failure($0) },deliveryFailures:task.deliveryView["failed"] as? Int ?? 0)
                    self.model.sharing = true
                    self.sharingService.present(urls, window: window) { [weak self] message, active in
                        if !active { try? FileManager.default.removeItem(at: staging) }
                        guard let self = self else { return }
                        self.model.sharing = active; self.model.deliverySummary = message
                        if var task = self.lastTask { task.shareState = message; self.lastTask = task; try? self.deliveryStore.save(task) }
                        if !active { self.drainLibraryUpdates() }
                    }
                }
            }
        }
    }

    private var outputChoiceRequest = UUID()
    func chooseDestination(_ destination: OutputDestination) {
        guard !model.isBusy, !model.sharing, !model.isPreview,
              let parent = settingsDialogParent else { return }
        let isToApple = model.settings.direction == .toApple
        if isToApple {
            guard [.folder,.photos,.folderAndPhotos].contains(destination),
                  model.settings.exportMode != .auxiliaryOnly || destination == .folder else { return }
        } else {
            guard model.settings.destinations.contains(destination) else { return }
        }
        let request = UUID(); outputChoiceRequest = request
        let snapshot = model.settings, sources = model.sources
        func commit(_ folder: URL?, _ albumID: String?, _ title: String?) {
            guard self.outputChoiceRequest == request, self.model.settings == snapshot, self.model.sources == sources else { return }
            if isToApple {
                self.model.confirmOutput(destination:destination,folder:folder,albumID:albumID,albumTitle:title)
            } else if destination == .share {
                self.model.selectDeliveryMode(.share)
            } else if let folder = folder {
                let normalized = NativeBatch.normalized(folder)
                self.model.selectDeliveryMode(destination)
                self.model.setOutput(folder)
                if self.model.output != normalized {
                    self.model.selectDeliveryMode(snapshot.destination)
                }
            }
        }
        func album(_ folder: URL?) {
            self.pickAlbum(parent:parent) { id,title in commit(folder,id,title) }
        }
        if destination == .photos { album(nil); return }
        if destination == .share { commit(nil,nil,nil); return }
        let panel = NSOpenPanel(); panel.title = AppText.text("选择输出文件夹"); panel.prompt = AppText.text("选择")
        panel.canChooseDirectories = true; panel.canChooseFiles = false; panel.canCreateDirectories = true
        panel.directoryURL = model.output
        panel.beginSheetModal(for:parent) { response in
            guard response == .OK, let folder = panel.url else { return }
            if destination == .folder || destination == .folderAndShare { commit(folder,nil,nil) }
            else { DispatchQueue.main.async { album(folder) } }
        }
    }
    private func pickAlbum(parent: NSWindow, completion: @escaping (String?,String) -> Void) {
        guard !model.isBusy, !model.sharing, !model.isPreview, !albumSelectionPending else { return }
        albumSelectionPending = true
        PhotoLibraryService.authorize { [weak self, weak parent] result in
            guard let self = self else { return }
            defer { self.albumSelectionPending = false }
            guard let parent = parent, self.settingsDialogParent === parent, !self.model.isBusy, !self.model.sharing else { return }
            if case .failure(let error) = result { self.model.errorMessage = error.localizedDescription; return }
            let albums = PhotoLibraryService.albums()
            let alert = NSAlert(); alert.messageText = AppText.text("输出相册")
            alert.informativeText = AppText.text("选择已有用户相册，或输入新相册名称。仅在转换成功后创建相册。")
            let popup = NSPopUpButton(frame:NSRect(x:0,y:38,width:300,height:28),pullsDown:false)
            popup.addItem(withTitle:AppText.text("按下方名称创建／查找"))
            popup.addItems(withTitles:albums.map { $0.localizedTitle ?? AppText.text("未命名相册") })
            if let index = albums.firstIndex(where:{ $0.localIdentifier == self.model.settings.albumID }) { popup.selectItem(at:index + 1) }
            let name = NSTextField(frame:NSRect(x:0,y:0,width:300,height:26)); name.stringValue = self.model.settings.albumTitle
            let view = NSView(frame:NSRect(x:0,y:0,width:300,height:70)); view.addSubview(popup); view.addSubview(name); alert.accessoryView = view
            alert.addButton(withTitle:AppText.text("选择")); alert.addButton(withTitle:AppText.text("取消"))
            alert.beginSheetModal(for:parent) { response in
                guard response == .alertFirstButtonReturn else { return }
                let index = popup.indexOfSelectedItem
                let title = (index > 0 ? albums[index - 1].localizedTitle ?? AppText.text("未命名相册") : name.stringValue).trimmingCharacters(in:.whitespacesAndNewlines)
                guard !title.isEmpty else { self.model.errorMessage = "请输入相册名称"; return }
                completion(index > 0 ? albums[index - 1].localIdentifier : nil,title)
            }
        }
    }

    func stopMonitoring() {
        libraryMonitor = nil; pendingAssets = [:]; model.libraryMonitoring = false
    }
    private func startMonitoring(_ scope: LibraryScope) {
        stopMonitoring()
        let monitor = PhotoLibraryMonitor(scope: scope)
        monitor.onChange = { [weak self, weak monitor] assets in
            guard let self, let monitor, self.libraryMonitor === monitor else { return }
            for asset in assets { self.pendingAssets[asset.localIdentifier] = asset }
            self.drainLibraryUpdates()
        }
        libraryMonitor = monitor; lastScope = scope; model.libraryMonitoring = true
        monitor.resumePending(from: deliveryStore) { [weak self, weak monitor] result in
            guard let self, let monitor, self.libraryMonitor === monitor else { return }
            switch result {
            case .success(let assets): monitor.onChange(assets)
            case .failure(let error): self.model.librarySummary = error.localizedDescription
            }
        }
    }

    private func drainLibraryUpdates() {
        guard model.libraryMonitoring, !model.manualDecisionPending, !model.isBusy, !model.sharing,
              monitoredBatch == nil, libraryPicker == nil, window?.attachedSheet == nil,
              let scope = lastScope, scope.direction == model.settings.direction, !pendingAssets.isEmpty else { return }
        guard PHPhotoLibrary.authorizationStatus(for: .readWrite) == .authorized else {
            stopMonitoring(); model.librarySummary = "图库监测已停止：权限不可用"; return
        }
        guard model.outputIsChosen else {
            model.librarySummary = "图库有新照片，请先确认输出位置"
            return
        }
        guard let child = model.beginMonitoredBatch() else { return }
        let batch = MacPlatformServices(model: child, loadRecentTasks: false)
        batch.window = window
        batch.monitoredScope = scope
        monitoredBatch = batch
        let assets = Array(pendingAssets.values)
        pendingAssets.removeAll()
        let reader = PhotoLibraryService(), token = StopToken()
        libraryReader = reader; readerToken = token
        DispatchQueue.global(qos: .userInitiated).async {
            let result = Result { () throws -> LibraryReadResult? in
                let excluded = self.deliveryStore.generatedAssetIDs
                let versions = try self.deliveryStore.inspectionVersions(assets.map(\.localIdentifier), scope: scope.key)
                var pendingVersions: [String: String] = [:]
                let candidates = assets.filter { asset in
                    let id = asset.localIdentifier
                    guard !excluded.contains(id) else { return false }
                    let version = PhotoLibraryService.version(asset, edited: scope.version == .edited)
                    guard versions[id] != version else { return false }
                    pendingVersions[id] = version
                    return true
                }
                guard !candidates.isEmpty else { return nil }
                try self.deliveryStore.queueInspections(pendingVersions, scope: scope.key)
                guard !token.isCancelled else { return nil }
                return try reader.export(candidates, scope: scope, store: self.deliveryStore, token: token) { _, _, message in
                    DispatchQueue.main.async { self.model.updateLibraryStatus(message) }
                }
            }
            DispatchQueue.main.async {
                self.libraryReader = nil; self.readerToken = nil
                switch result {
                case .failure(let error):
                    self.model.librarySummary = error.localizedDescription
                    self.finishMonitoredBatch()
                case .success(nil):
                    self.finishMonitoredBatch()
                case .success(.some(let read)):
                    if !read.urls.isEmpty { batch.ownedPhotoCopies.append(read.root) }
                    self.model.librarySummary = "自动识别 \(read.urls.count) · 静态跳过 \(read.skipped) · 待读取 \(read.deferred)"
                    guard !token.isCancelled, !read.urls.isEmpty, let id = child.beginLibraryImport() else {
                        self.finishMonitoredBatch()
                        return
                    }
                    batch.origins = read.origins
                    child.finishLibraryImport(id: id, urls: read.urls, error: nil, output: child.output ?? self.deliveryStore.root,
                                              direction: scope.direction, appending: false, origins: read.origins)
                    self.observeMonitoredBatch(batch)
                }
            }
        }
    }

    private func observeMonitoredBatch(_ batch: MacPlatformServices) {
        var started = false
        batch.model.progressState.$status.receive(on: DispatchQueue.main).sink { [weak self, weak batch] status in
            guard let self, let batch, self.monitoredBatch === batch else { return }
            self.model.updateLibraryStatus(status)
        }.store(in: &batch.subscriptions)
        batchObservation = batch.model.$phase.combineLatest(batch.model.$sharing)
            .receive(on: DispatchQueue.main).sink { [weak self, weak batch] _ in
                guard let self, let batch, self.monitoredBatch === batch else { return }
                let child = batch.model
                // Conversion and delivery can transition through completed in one run-loop turn.
                guard !child.isBusy, !child.sharing else { return }
                if !started, child.phase == .ready, self.model.phase != .stopping {
                    started = true
                    batch.startMonitoredConversion()
                    batch.consumeMigration()
                    if child.isBusy || child.reviewedMigration != nil { return }
                }
                if let error = child.errorMessage { self.model.librarySummary = error }
                else if !child.deliverySummary.isEmpty { self.model.librarySummary = child.deliverySummary }
                self.model.recentTasksAvailable = self.model.recentTasksAvailable || child.recentTasksAvailable
                self.finishMonitoredBatch()
            }
    }

    private func finishMonitoredBatch() {
        batchObservation = nil
        if model.phase == .stopping { model.librarySummary = "本次自动处理已停止" }
        if let batch = monitoredBatch {
            // Recent Results can still need originals to resume an interrupted export.
            if batch.lastTask?.originalExport != nil || batch.lastTask?.originalStaging != nil {
                ownedPhotoCopies.append(contentsOf: batch.ownedPhotoCopies)
                batch.ownedPhotoCopies.removeAll()
            }
            if let task = batch.sessionTask {
                lastTask = task
                model.shareReady = task.canShare
                batch.sessionTask = nil
            }
            batch.cleanup()
        }
        monitoredBatch = nil
        model.endMonitoredBatch()
    }

    private func recentTasks() -> [DeliveryTaskSummary] {
        var summaries = deliveryStore.summaries()
        if let task = sessionTask, let summary = DeliveryStore.summary(for: task) { summaries.append(summary) }
        return summaries.filter { $0.hasRecord }.sorted { $0.created > $1.created }
    }

    private func taskDetail(_ id: String) -> DeliveryTask? {
        if let task = sessionTask, task.id == id { return task }
        return deliveryStore.task(id)
    }

    func showRecentTasks() {
        guard !model.isBusy, !model.sharing, let window = window, window.attachedSheet == nil else { return }
        let panel = NSWindow(contentRect: NSRect(x: 0, y: 0,
            width: min(760, max(WindowSizing.recent.width, window.contentLayoutRect.width - 24)),
            height: min(580, max(WindowSizing.recent.height, window.contentLayoutRect.height - 24))),
            styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
        panel.title = AppText.text("最近转换结果")
        panel.contentMinSize = WindowSizing.recent
        panel.isReleasedWhenClosed = false
        var retryTask: DeliveryTask?
        var exportTask: DeliveryTask?
        var originalsTask: DeliveryTask?
        panel.contentView = NSHostingView(rootView: RecentTasksView(
            model: model, initialTasks: recentTasks(),
            load: { [weak self] id in self?.taskDetail(id) },
            close: { window.endSheet(panel) },
            retry: { task in retryTask = task; window.endSheet(panel) },
            export: { task in exportTask = task; window.endSheet(panel) },
            originals: { task in originalsTask = task; window.endSheet(panel) },
            remove: { [weak self] task in
                guard let self = self, !self.model.isBusy, !self.model.sharing else { throw Failure("请先完成当前任务或共享") }
                if task.recordHistory == false {
                    self.deliveryStore.removeTransientTask(task)
                    if self.sessionTask?.id == task.id { self.sessionTask = nil }
                } else {
                    try self.deliveryStore.removeTask(task, active: [])
                }
                let tasks = self.recentTasks()
                self.historySelection = tasks.first
                self.lastTask = nil
                self.model.shareReady = tasks.first?.canShare == true
                self.model.recentTasksAvailable = !tasks.isEmpty
                return tasks
            }))
        window.beginSheet(panel) { [weak self] _ in
            panel.orderOut(nil)
            panel.contentView = nil
            guard let self = self, !self.model.isBusy, !self.model.sharing else { return }
            if let task = exportTask { self.exportResults(task); return }
            if let task = originalsTask { self.batchDecision = nil; self.finishTaskFiles(task,retryFolder:true); return }
            guard let task = retryTask else { return }
            self.lastTask = task
            self.model.shareReady = task.canShare
            switch task.deliveryView["retry"] as? String {
            case "share": self.shareTask(task,retry:true)
            case "photos": self.importTask(task,retry:true)
            default: break
            }
        }
    }

    func openOutput() {
        guard model.canOpenOutput, let output = model.outputToOpen else { return }
        NSWorkspace.shared.open(output)
    }

    func showReport() {
        guard let report = model.report else { return }
        if let old = reportWindow { old.close() }
        let panel = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 720, height: 520),
            styleMask: [.titled, .closable, .resizable, .miniaturizable], backing: .buffered, defer: false)
        panel.title = AppText.text("处理报告"); panel.isReleasedWhenClosed = false
        panel.contentMinSize = WindowSizing.report
        panel.contentView = NSHostingView(rootView:ReportView(report:report,actions:actions)
            .frame(minWidth:WindowSizing.report.width,minHeight:WindowSizing.report.height))
        panel.contentMinSize = WindowSizing.report
        panel.center(); panel.makeKeyAndOrderFront(nil); reportWindow = panel
    }

    private func presentExistingOutput(source: URL, target: URL, reply: @escaping (ExistingOutputDecision) -> Void) {
        guard let window = window, model.phase == .awaitingDecision else { reply(.cancel); return }
        if let decision = batchDecision { reply(decision); return }
        let alert = NSAlert(); outputAlert = alert
        alert.messageText = AppText.text("已有输出")
        alert.informativeText = AppText.text("照片：\(source.lastPathComponent)\n已有输出：\(target.path)\n\n校验并复用会核对来源、范围、设置和输出文件，匹配时继续且不重新处理。跳过会保留已有文件。覆盖会在新结果完成并通过校验后替换输出文件夹；失败时保留旧结果。")
        alert.alertStyle = .warning
        alert.addButton(withTitle: AppText.text("校验并复用"))
        alert.addButton(withTitle: AppText.text("覆盖"))
        alert.addButton(withTitle: AppText.text("跳过"))
        alert.addButton(withTitle: AppText.text("停止本次任务")).keyEquivalent = "\u{1b}"
        alert.showsSuppressionButton = true
        alert.suppressionButton?.title = AppText.text("将此选择应用于本次所有已有输出")
        alert.beginSheetModal(for: window) { [weak self, weak alert] response in
            let choice: ExistingOutputDecision
            switch response {
            case .alertFirstButtonReturn: choice = .resume
            case .alertSecondButtonReturn: choice = .overwrite
            case .alertThirdButtonReturn: choice = .skip
            default: choice = .cancel
            }
            if choice != .cancel && alert?.suppressionButton?.state == .on { self?.batchDecision = choice }
            if self?.outputAlert === alert { self?.outputAlert = nil }
            reply(choice)
        }
    }

    func cancelPendingActivity() {
        monitoredBatch?.model.stop()
        libraryPicker?.cancel(); readerToken?.cancel(); libraryReader?.cancel()
        if let alert = outputAlert {
            outputAlert = nil
            window?.endSheet(alert.window, returnCode: .abort)
            alert.window.orderOut(nil)
        }
    }

    private func acceptDrop(_ providers: [NSItemProvider], output: Bool) -> Bool {
        guard output ? (!model.isBusy && !model.sharing && !model.isPreview) : model.canAppendSources else { return false }
        let providers = providers.filter { $0.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier) }
        guard !providers.isEmpty else { return false }
        // Independent additions share the current clear/import generation; a
        // second drop must not discard the first drop's asynchronous URL load.
        let request = dropRequest
        let group = DispatchGroup(), lock = NSLock()
        var urls: [(Int, URL)] = []
        for (index, provider) in providers.enumerated() {
            group.enter()
            provider.loadItem(forTypeIdentifier: UTType.fileURL.identifier, options: nil) { item, _ in
                defer { group.leave() }
                let url: URL?
                if let data = item as? Data { url = URL(dataRepresentation: data, relativeTo: nil) }
                else if let value = item as? URL { url = value }
                else if let value = item as? String { url = URL(string: value) }
                else { url = nil }
                if let url = url, url.isFileURL { lock.lock(); urls.append((index, url)); lock.unlock() }
            }
        }
        group.notify(queue: .main) { [weak self] in
            guard let self = self, self.dropRequest == request,
                  output ? !self.model.isBusy : self.model.canAppendSources else { return }
            let ordered = urls.sorted { $0.0 < $1.0 }.map { $0.1 }
            if output {
                if ordered.count == 1, let url = ordered.first { self.model.setOutput(url) }
                else { self.model.errorMessage = "请拖入一个输出文件夹。" }
            } else if !ordered.isEmpty { self.openSources(ordered) }
        }
        return true
    }

    func cleanup() {
        batchObservation = nil
        monitoredBatch?.cleanup()
        stopMonitoring(); readerToken?.cancel(); libraryReader?.cancel()
        // Parsed still/video snapshots of the user's photos live in a private temp
        // folder; the app-lifetime service never deinitializes, so purge it on quit.
        model.purgeTemporaryFiles()
        for root in ownedPhotoCopies { try? FileManager.default.removeItem(at: root) }
        ownedPhotoCopies.removeAll()
        if !model.isBusy, !model.sharing, let task = sessionTask {
            deliveryStore.removeTransientTask(task)
            sessionTask = nil
        }
    }
}

// Presentation only: retry and cache removal keep the existing delivery/store paths.
struct RecentTasksView: View {
    @ObservedObject var model: WorkspaceModel
    @State private var tasks: [DeliveryTaskSummary]
    @State private var selection: String?
    @State private var detail: DeliveryTask?
    @State private var cleanupPresented = false
    @State private var cleanupError: String?
    let load: (String) -> DeliveryTask?
    let close: () -> Void
    let retry: (DeliveryTask) -> Void
    let export: (DeliveryTask) -> Void
    let originals: (DeliveryTask) -> Void
    let remove: (DeliveryTask) throws -> [DeliveryTaskSummary]

    init(model: WorkspaceModel, initialTasks: [DeliveryTaskSummary], load: @escaping (String) -> DeliveryTask?, close: @escaping () -> Void,
         retry: @escaping (DeliveryTask) -> Void, export: @escaping (DeliveryTask) -> Void, originals: @escaping (DeliveryTask) -> Void, remove: @escaping (DeliveryTask) throws -> [DeliveryTaskSummary]) {
        self.model = model
        _tasks = State(initialValue: initialTasks)
        _selection = State(initialValue: initialTasks.first?.id)
        self.load = load; self.close = close; self.retry = retry; self.export = export; self.originals = originals; self.remove = remove
    }

    private var selectedTask: DeliveryTask? {
        guard detail?.id == selection else { return nil }
        return detail
    }

    private func loadSelection() {
        detail = selection.flatMap(load)
    }
    private func existingFiles(_ task: DeliveryTask) -> [URL] {
        let paths = (task.results + (task.originalResults ?? [])).flatMap(\.files) + (task.originalExport?.outputs ?? []) + (task.resultExport?.outputs ?? [])
        return paths.filter { FileManager.default.fileExists(atPath: $0) }
            .map { URL(fileURLWithPath: $0) }
    }
    private func deliveryStatus(_ task: DeliveryTask) -> String {
        if !task.importSummary.isEmpty { return task.importSummary }
        if task.settings.direction.exportsAndroid, task.canShare { return task.shareState }
        if task.results.isEmpty, let record = task.originalExport ?? task.originalStaging { return record.summary }
        return task.cancelled ? "任务已停止，已完成结果保留" : "转换结果已保存"
    }

    var body: some View {
        VStack(alignment:.leading,spacing:0) {
            HStack {
                VStack(alignment:.leading,spacing:4) {
                    Text(AppText.text("最近结果")).font(.title3.weight(.semibold))
                    Text(AppText.text(tasks.isEmpty ? "处理与导出任务会保留在这里" : "\(tasks.count) 次任务"))
                        .font(.callout).foregroundColor(.secondary)
                }
                Spacer()
                Button(AppText.text("完成"),action:close).keyboardShortcut(.defaultAction)
            }.padding(16)
            Divider()
            if tasks.isEmpty {
                VStack(spacing:12) {
                    Image(systemName:"clock.arrow.circlepath").font(.title).foregroundColor(.secondary)
                    Text(AppText.text("暂无转换结果")).font(.headline)
                    Text(AppText.text("完成转换后，可在这里查看文件、再次导入或共享。"))
                        .font(.callout).foregroundColor(.secondary).multilineTextAlignment(.center)
                }.padding(24).frame(maxWidth:.infinity,maxHeight:.infinity)
            } else {
                history
                Divider()
                if let task = selectedTask {
                    taskDetails(task)
                    Divider()
                    taskActions(task)
                } else {
                    Text(AppText.text(selection == nil ? "选择一条记录查看结果" : "无法读取此任务")).foregroundColor(.secondary)
                        .frame(maxWidth:.infinity,maxHeight:.infinity)
                }
            }
        }
        .background(InterfaceStyle.canvas)
        .tint(InterfaceStyle.accent).accentColor(InterfaceStyle.accent)
        .frame(minWidth:WindowSizing.recent.width,minHeight:WindowSizing.recent.height)
        .dismissOnEscape(close)
        .onAppear(perform: loadSelection)
        .onChange(of: selection) { _ in loadSelection() }
        .alert(AppText.text("移除记录与缓存？"),isPresented:$cleanupPresented) {
            Button(AppText.text("取消"),role:.cancel) {}
            Button(AppText.text("移除"),role:.destructive) {
                guard let task = selectedTask else { return }
                do { tasks = try remove(task); selection = tasks.first?.id; cleanupError = nil }
                catch { cleanupError = error.localizedDescription }
            }
        } message: {
            Text(AppText.text("移除此任务的记录和应用缓存。用户输出文件夹与图库照片会保留；缓存清理后无法再次导入或共享。"))
        }
    }

    private var history: some View {
        List(selection:$selection) {
            ForEach(tasks) { task in
                historyRow(task).tag(task.id)
            }
        }.listStyle(.plain).frame(minHeight:100,idealHeight:150,maxHeight:180)
            .accessibilityLabel(AppText.text("转换历史"))
    }

    private func historyRow(_ task: DeliveryTaskSummary) -> some View {
        VStack(alignment:.leading,spacing:5) {
            HStack(spacing:8) {
                Text(task.created,style:.date)
                Text(task.created,style:.time).foregroundColor(.secondary)
            }
            Text(AppText.text((task.hasResults ? task.resultSummary : "原样导出任务") + " · " + task.target.title))
                .font(.callout).foregroundColor(.secondary)
        }.padding(.vertical,6)
    }

    private func taskDetails(_ task: DeliveryTask) -> some View {
        ScrollView {
            VStack(alignment:.leading,spacing:12) {
              Group {
                Label(AppText.text(deliveryStatus(task)),systemImage:task.cancelled ? "stop.circle" : "tray.full")
                    .font(.headline).textSelection(.enabled)
                Text(AppText.text(task.settings.direction.title)).font(.callout).foregroundColor(.secondary)
                if !task.processingSummary.isEmpty { Text(AppText.text(task.processingSummary)).font(.caption).foregroundColor(.secondary) }
                Divider()
                Text(AppText.text("保存位置")).font(.callout.weight(.semibold))
                Text(AppText.text(task.output)).font(.callout).textSelection(.enabled).fixedSize(horizontal:false,vertical:true)
                if task.settings.destination.importsPhotos { Text(AppText.text("相册：") + task.settings.albumTitle).font(.callout) }
                if task.cancelled { Text(AppText.text("仅保留已完成的结果。")).font(.callout).foregroundColor(.secondary) }
              }
              Group {
                if let error = task.preparationError {
                    Text(AppText.text(error)).font(.callout).foregroundColor(.secondary).textSelection(.enabled)
                }
                if let record = task.originalExport { exportDetails(record) }
                if let record = task.originalStaging { exportDetails(stagedDetails(record)) }
                if let record = task.resultExport { exportDetails(record) }
                if task.results.contains(where: { result in
                    result.files.isEmpty || result.files.contains { !FileManager.default.fileExists(atPath:$0) }
                }) {
                    Label(AppText.text("部分文件已移走或清理，请重新转换后重试。"),systemImage:"exclamationmark.triangle")
                        .font(.callout).foregroundColor(.secondary)
                }
                if let error = cleanupError { Text(AppText.text(error)).foregroundColor(.red).textSelection(.enabled) }
              }
            }.frame(maxWidth:.infinity,alignment:.leading).padding(16)
        }.frame(maxHeight:.infinity)
    }

    private func stagedDetails(_ record: FileExportRecord) -> FileExportRecord {
        var details = record
        details.kind = "original-staging"
        return details
    }

    private func exportDetails(_ record: FileExportRecord) -> some View {
        VStack(alignment:.leading,spacing:6) {
            Divider()
            Text(AppText.text(record.summary)).font(.callout.weight(.semibold))
            Text(AppText.text(record.output)).font(.caption).textSelection(.enabled)
            if let detail = record.detail { Text(AppText.text(detail)).font(.callout).foregroundColor(.secondary).textSelection(.enabled) }
            ForEach(Array(exportLines(record).enumerated()),id:\.offset) { line in
                Text(AppText.text(line.element)).font(.caption).foregroundColor(.secondary).textSelection(.enabled)
            }
        }
    }
    private func exportLines(_ record: FileExportRecord) -> [String] {
        guard let data = record.report,
              let report = try? JSONSerialization.jsonObject(with:data) as? [String:Any],
              let files = report["files"] as? [[String:Any]] else { return [] }
        let titles = ["copied":"已生成副本","resumed":"导出复用","skipped":"已跳过","failed":"失败"]
        return files.map { file in
            let source = file["source"] as? String ?? "项目"
            let state = file["status"] as? String ?? "未完成"
            let detail = file["detail"] as? String ?? ""
            return source + " · " + (titles[state] ?? state) + " · " + detail
        }
    }

    private func taskActions(_ task: DeliveryTask) -> some View {
        HStack(spacing:12) {
            // Export is secondary (also in the result and File menus); keeping it in
            // "More" stops the action row truncating at the sheet's minimum width.
            Menu(AppText.text("更多")) {
                Button(AppText.text("导出转换结果…")) { export(task) }
                    .disabled(task.results.isEmpty || model.isBusy || model.sharing)
                Divider()
                Button(AppText.text("移除记录与缓存…"),role:.destructive) { cleanupPresented = true }
                    .disabled(model.isBusy || model.sharing)
            }.fixedSize()
            Spacer(minLength:0)
            Button(AppText.text("查看文件")) { NSWorkspace.shared.activateFileViewerSelecting(existingFiles(task)) }
                .disabled(existingFiles(task).isEmpty).fixedSize()
            if task.originalExport != nil {
                Button(AppText.text("继续原样导出")) { originals(task) }.disabled(model.isBusy || model.sharing).fixedSize()
            }
            if let action = task.deliveryView["retry"] as? String, action != "none" {
                Button(AppText.text(action == "share" ? "再次共享…" : "再次导入图库…")) { retry(task) }
                    .disabled(model.isBusy || model.sharing).fixedSize()
                    .help(AppText.text("使用已校验的结果再次交付，不重新转换"))
            }
        }.padding(16).recordLayout("recent-actions")
    }
}
