import AppKit
import SwiftUI
import UniformTypeIdentifiers

struct WorkspaceView: View {
    @Environment(\.locale) private var locale
    @ObservedObject var model: WorkspaceModel
    let actions: WorkspaceActions
    // Title-bar geometry measured from the host window; the header row shares it.
    @ObservedObject var chrome = WindowChrome()
    var layoutObserver: ([String: CGRect]) -> Void = { _ in }
    @State private var showingError = false
    @State private var showingOutputChoices = false
    @State private var furthestStep: WorkspaceStep = .direction
    @State private var showExperimentalDirections = false

    private static let directionGridColumns = [GridItem(.adaptive(minimum:230),spacing:12)]
    private static func isExperimentalDirection(_ preset: MigrationTargetPreset) -> Bool {
        preset != .apple && preset != .honorToGoogle
    }

    private var queueScope: Binding<PhotoQueueScope> {
        Binding(get:{ .all },
                set:{ model.selectQueueScope($0) })
    }
    private var canContinueImport: Bool {
        model.migrationTargetConfirmed && !model.isBusy && !model.sharing && !model.items.isEmpty &&
            (!model.hasExplicitSelection || !model.selectedIDs.isEmpty)
    }
    private var executionActive: Bool {
        let phases: [TaskPhase] = [.converting,.awaitingDecision,.delivering,.stopping]
        return phases.contains(model.phase) || model.sharing
    }
    private var queueIsVisible: Bool {
        model.workspaceStep != .direction
    }

    var body: some View {
        GeometryReader { geometry in
            let layout = WorkspaceLayout(size:geometry.size)
            HStack(spacing:0) {
                workspaceCanvas(layout)
                    .frame(maxWidth:.infinity,maxHeight:.infinity)
                Divider()
                workflowSidebar
                    .frame(width:geometry.size.width < 900 ? 264 : 300)
                    .frame(maxHeight:.infinity)
            }
            .background(InterfaceStyle.canvas)
            .coordinateSpace(name:"workspace").recordLayout("workspace")
            .onLayoutFramesChange(layoutObserver)
        }
        .ignoresSafeArea(.container,edges:.top).font(.body)
        .tint(InterfaceStyle.accent).accentColor(InterfaceStyle.accent)
        .onAppear {
            if model.migrationTargetConfirmed && Self.isExperimentalDirection(model.migrationTarget) {
                showExperimentalDirections = true
            }
            #if UI_DIAGNOSTICS
            if let index = CommandLine.arguments.firstIndex(of:"--ui-scope"), index + 1 < CommandLine.arguments.count,
               let value = PhotoQueueScope(rawValue:CommandLine.arguments[index + 1]) { model.selectQueueScope(value) }
            if let index = CommandLine.arguments.firstIndex(of:"--ui-click-route"), index + 1 < CommandLine.arguments.count,
               let preset = MigrationTargetPreset(rawValue:CommandLine.arguments[index + 1]),
               Self.isExperimentalDirection(preset) {
                showExperimentalDirections = true
            }
            if let index = CommandLine.arguments.firstIndex(of:"--direction"), index + 1 < CommandLine.arguments.count,
               ["to-android","android-to-android"].contains(CommandLine.arguments[index + 1]) {
                showExperimentalDirections = true
            }
            #endif
        }
        .onChange(of:model.migrationTargetConfirmed) { confirmed in
            if confirmed && Self.isExperimentalDirection(model.migrationTarget) {
                showExperimentalDirections = true
            }
        }
        .onChange(of:model.workspaceStep) { step in
            if step.rawValue > furthestStep.rawValue { furthestStep = step }
        }
        .onChange(of:model.phase) { phase in
            if phase == .converting { model.workspaceStep = .results }
        }
        .onChange(of:model.sources.isEmpty) { empty in
            if empty && !executionActive { model.workspaceStep = model.migrationTargetConfirmed ? .importPhotos : .direction; furthestStep = model.workspaceStep }
        }
        // A new route re-plans the queue; steps 3–5 of the old route are stale.
        .onChange(of:model.settings.direction) { _ in
            guard !executionActive else { return }
            let floor: WorkspaceStep = model.migrationTargetConfirmed ? .importPhotos : .direction
            if furthestStep.rawValue > floor.rawValue { furthestStep = floor }
            if model.workspaceStep.rawValue > furthestStep.rawValue { model.workspaceStep = furthestStep }
        }
        .onChange(of:model.migrationReviewPresented) { presented in
            if presented {
                model.migrationReviewPresented = false
                model.workspaceStep = model.canReviewMigration ? .preview : model.migrationTargetConfirmed ? .importPhotos : .direction
            }
        }
        .alert(AppText.text("无法完成操作"),isPresented:$showingError) { Button(AppText.text("好"),role:.cancel) {} }
            message: { Text(AppText.text(model.errorMessage ?? "")) }
    }

    private func workspaceCanvas(_ layout: WorkspaceLayout) -> some View {
        VStack(spacing:0) {
            HStack(alignment:.center,spacing:12) {
                HStack(alignment:.firstTextBaseline,spacing:8) {
                    Text(AppText.text(model.workspaceStep.title)).font(.headline).fixedSize()
                    Text(AppText.text(model.workspaceStep.detail)).font(.caption).foregroundColor(.secondary)
                        .lineLimit(1).truncationMode(.tail).help(AppText.text(model.workspaceStep.detail))
                }.recordLayout("canvas-title")
                Spacer(minLength:0)
                resultMenu
            }
            // The header shares the title-bar row: start after the traffic lights
            // and match the bar's height so the title centres on them.
            .padding(.leading,chrome.leadingInset).padding(.trailing,12)
            .frame(height:chrome.barHeight).frame(maxWidth:.infinity)
            .background(WindowDragArea()).recordLayout("canvas-header")
            Divider()
            // Keep the browser mounted across steps so marquee, preview and scroll state survive.
            ZStack {
                PhotoQueueView(model:model,actions:actions,short:layout.short,scope:queueScope,
                               selectionEnabled:queueIsVisible && !executionActive)
                    .environment(\.workspaceTaskFeedback,AnyView(taskFeedback))
                    .opacity(queueIsVisible ? 1 : 0)
                    .allowsHitTesting(queueIsVisible)
                    .accessibilityHidden(!queueIsVisible)
                if model.workspaceStep == .direction { directionCanvas }
            }.frame(maxWidth:.infinity,maxHeight:.infinity)
        }
    }
    private var taskFeedback: some View {
        WorkspaceTaskFeedback(model:model,progressState:model.progressState,actions:actions,showError:{ showingError = true })
    }

    private var workflowSidebar: some View {
        VStack(spacing:0) {
            HStack(alignment:.firstTextBaseline) {
                Text(AppText.text("操作步骤")).font(.headline)
                Spacer(minLength:0)
                Text(AppText.text("第 \(model.workspaceStep.rawValue) 步 / 共 \(WorkspaceStep.allCases.count) 步"))
                    .font(.caption).foregroundColor(.secondary)
            }
            .padding(.horizontal,12).frame(height:chrome.barHeight).frame(maxWidth:.infinity)
            .background(WindowDragArea()).recordLayout("sidebar-header")
            Divider()
            VStack(alignment:.leading,spacing:10) {
                VStack(spacing:3) {
                    ForEach(WorkspaceStep.allCases) { step in workflowStep(step) }
                }.accessibilityElement(children:.contain)
                    .accessibilityLabel(AppText.text("完整操作流程，共五步"))
                Divider()
                HStack(spacing:8) {
                    Button(AppText.text("返回")) {
                        // Skip steps whose prerequisites no longer hold instead of reopening them.
                        var candidate = WorkspaceStep(rawValue:model.workspaceStep.rawValue - 1)
                        while let step = candidate, !canVisit(step) { candidate = WorkspaceStep(rawValue:step.rawValue - 1) }
                        if let previous = candidate { model.workspaceStep = previous }
                    }.disabled(model.workspaceStep == .direction)
                        .help(AppText.text("返回上一步，保留当前选择和设置"))
                    primaryAction.frame(maxWidth:.infinity)
                }.controlSize(.large).recordLayout("command-bar")
                Text(AppText.text(primaryActionHint)).font(.caption).foregroundColor(.secondary)
                    .fixedSize(horizontal:false,vertical:true)
                    .frame(maxWidth:.infinity,minHeight:28,alignment:.leading)
            }.padding(12)
            Divider()
            Group {
                switch model.workspaceStep {
                case .direction:
                    directionSummary
                case .importPhotos:
                    sourceSidebar
                case .conversion:
                    ExportSettingsView(model:model,actions:actions,section:.conversion)
                case .preview:
                    ExportSettingsView(model:model,actions:actions,section:.delivery)
                case .results:
                    resultSidebar
                }
            }
            .frame(maxWidth:.infinity,maxHeight:.infinity,alignment:.topLeading)
            .disabled(executionActive)
        }.background(InterfaceStyle.content).recordLayout("workflow-sidebar")
    }
    private func workflowStep(_ step: WorkspaceStep) -> some View {
        let current = model.workspaceStep == step
        let available = canVisit(step)
        return Button {
            guard available else { return }
            model.workspaceStep = step
        } label: {
            HStack(alignment:.top,spacing:9) {
                Text(AppText.text("\(step.rawValue)")).font(.caption.weight(.semibold))
                    .frame(width:24,height:24)
                    .background(current ? InterfaceStyle.accent : InterfaceStyle.canvas)
                    .foregroundColor(current ? InterfaceStyle.accentForeground : .secondary)
                    .clipShape(Circle())
                VStack(alignment:.leading,spacing:2) {
                    HStack {
                        Text(AppText.text(step.title)).font(.callout.weight(current ? .semibold : .regular))
                        Spacer(minLength:0)
                        Text(AppText.text(current ? "当前" : available ? "可查看" : "待进行"))
                            .font(.caption2).foregroundColor(.secondary)
                    }
                }
            }.padding(.horizontal,8).padding(.vertical,5).frame(maxWidth:.infinity,alignment:.leading)
                .background(current ? InterfaceStyle.selection : .clear)
                .cornerRadius(InterfaceStyle.controlRadius)
                .contentShape(Rectangle())
        }.buttonStyle(WorkflowStepButtonStyle()).disabled(!available)
            // Future steps stay legible, and explain their prerequisites instead of disappearing.
            .help(AppText.text(available ? "查看\(step.title)，保留当前选择和设置" : "完成前面的步骤后进入\(step.title)"))
            .accessibilityLabel(AppText.text("第 \(step.rawValue) 步，\(step.title)"))
            .accessibilityHint(AppText.text(step.detail))
            .accessibilityValue(AppText.text(current ? "当前步骤" : available ? "可查看" : "完成前面的步骤后进入"))
            .accessibilityAddTraits(current ? .isSelected : [])
            .accessibilityIdentifier("workflow-step-\(step.rawValue)")
            .recordLayout("workflow-step-\(step.rawValue)")
    }
    // Steps 3 and 4 need a valid scope now; the furthest-visited step only keeps
    // them browsable while a frozen task runs, so an emptied selection or rescan
    // can never reopen a stale plan.
    private func canVisit(_ step: WorkspaceStep) -> Bool {
        let visitedWhileRunning = executionActive && furthestStep.rawValue >= step.rawValue
        switch step {
        case .direction: return true
        case .importPhotos: return model.migrationTargetConfirmed
        case .conversion: return model.migrationTargetConfirmed && (canContinueImport || visitedWhileRunning)
        case .preview: return model.migrationTargetConfirmed && (model.canReviewMigration || visitedWhileRunning)
        case .results: return executionActive || model.report != nil || !model.deliverySummary.isEmpty || model.workspaceStep == .results
        }
    }
    private var directionCanvas: some View {
        ScrollView {
            VStack(alignment:.leading,spacing:18) {
                directionNoticeBanner
                VStack(alignment:.leading,spacing:10) {
                    HStack(alignment:.firstTextBaseline,spacing:8) {
                        Text(AppText.text("常用方向")).font(.headline)
                        Text(AppText.text("已验证的主要迁移路线"))
                            .font(.caption).foregroundColor(.secondary).lineLimit(1).truncationMode(.tail)
                    }
                    LazyVGrid(columns:Self.directionGridColumns,alignment:.leading,spacing:12) {
                        directionCard(.apple)
                        directionCard(.honorToGoogle)
                    }
                }
                Divider()
                VStack(alignment:.leading,spacing:12) {
                    HStack(alignment:.center,spacing:10) {
                        Toggle(AppText.text("显示实验性方向"),isOn:$showExperimentalDirections)
                            .toggleStyle(.checkbox)
                            .font(.callout.weight(.medium))
                            .accessibilityIdentifier("experimental-directions-toggle")
                        Text(AppText.text("包含苹果到安卓与 Google → 荣耀"))
                            .font(.caption).foregroundColor(.secondary).lineLimit(1).truncationMode(.tail)
                    }
                    if !showExperimentalDirections && model.migrationTargetConfirmed && Self.isExperimentalDirection(model.migrationTarget) {
                        Text(AppText.text("当前已选实验方向；可在右侧继续，或点击上方卡片切换。"))
                            .font(.caption).foregroundColor(.secondary)
                    }
                    if showExperimentalDirections {
                        VStack(alignment:.leading,spacing:10) {
                            HStack(alignment:.firstTextBaseline,spacing:8) {
                                Text(AppText.text("苹果到安卓")).font(.headline)
                                DirectionBadge(title:"实验",style:.muted)
                                Text(AppText.text("Apple 实况 · 静态 HDR · 不支持连拍"))
                                    .font(.caption).foregroundColor(.secondary).lineLimit(1).truncationMode(.tail)
                            }
                            LazyVGrid(columns:Self.directionGridColumns,alignment:.leading,spacing:12) {
                                ForEach([MigrationTargetPreset.google,.xiaomi,.samsung,.huawei,.honor,.oppo,.vivo],id:\.self) { preset in
                                    directionCard(preset)
                                }
                            }
                        }
                        VStack(alignment:.leading,spacing:10) {
                            HStack(alignment:.firstTextBaseline,spacing:8) {
                                Text(AppText.text("安卓到安卓")).font(.headline)
                                DirectionBadge(title:"实验",style:.muted)
                                Text(AppText.text("仅支持定向 JPEG 路线"))
                                    .font(.caption).foregroundColor(.secondary).lineLimit(1).truncationMode(.tail)
                            }
                            LazyVGrid(columns:Self.directionGridColumns,alignment:.leading,spacing:12) {
                                directionCard(.googleToHonor)
                            }
                        }
                    }
                }
            }.padding(16).frame(maxWidth:.infinity,alignment:.leading)
        }.background(InterfaceStyle.gallery).recordLayout("direction-canvas")
    }
    private var directionNoticeBanner: some View {
        HStack(alignment:.center,spacing:8) {
            Image(systemName:"info.circle").foregroundColor(InterfaceStyle.accent)
            Text(AppText.text("原片只读，建议保留备份；仅支持下列已验证路线，实际范围以扫描预览为准，实验 HDR 默认关闭。"))
                .font(.caption).foregroundColor(.secondary).fixedSize(horizontal:false,vertical:true)
        }
        .padding(.horizontal,12).padding(.vertical,9)
        .frame(maxWidth:.infinity,alignment:.leading)
        .background(InterfaceStyle.content)
        .cornerRadius(InterfaceStyle.controlRadius)
        .overlay(RoundedRectangle(cornerRadius:InterfaceStyle.controlRadius)
            .stroke(InterfaceStyle.separator,lineWidth:0.5))
    }
    private func directionCard(_ preset: MigrationTargetPreset) -> some View {
        let selected = model.migrationTargetConfirmed && model.migrationTarget == preset
        return DirectionCardButton(
            preset:preset,
            selected:selected,
            disabled:!model.canSwitchDirection || executionActive,
            action:{ model.selectMigrationTarget(preset); model.workspaceStep = .importPhotos }
        ) {
            VStack(alignment:.leading,spacing:8) {
                HStack(alignment:.center,spacing:10) {
                    directionIconBadge(directionSymbol(for:preset),size:28,selected:selected)
                    Text(AppText.text(directionCardTitle(preset)))
                        .font(.callout.weight(.semibold)).foregroundColor(.primary).lineLimit(1)
                    Spacer(minLength:0)
                    Image(systemName:"chevron.right").font(.caption.weight(.semibold)).foregroundColor(.secondary)
                }
                HStack(spacing:5) {
                    ForEach(directionCardBadges(preset),id:\.title) { badge in
                        DirectionBadge(title:badge.title,style:badge.muted ? .muted : .standard)
                    }
                }
                Text(AppText.text(directionCardNote(preset)))
                    .font(.caption).foregroundColor(.secondary).lineLimit(2)
                    .frame(maxWidth:.infinity,alignment:.leading)
            }
            .padding(12)
            .frame(maxWidth:.infinity,minHeight:104,alignment:.topLeading)
        }
    }
    private func directionCardBadges(_ preset: MigrationTargetPreset) -> [(title: String, muted: Bool)] {
        switch preset {
        case .apple:
            return [("实况",false),("静态 HDR",false),("连拍",false),("实验 EHDR",true)]
        case .honorToGoogle:
            return [("实况",false),("静态 HDR",false),("仅 JPEG",false),("实验 EHDR",true)]
        case .googleToHonor:
            return [("实验",true),("实况",false),("仅 JPEG",false)]
        default:
            return [("实验",true),(preset.vendor.supportsHEIC ? "JPEG / HEIC" : "JPEG",false)]
        }
    }
    private func directionCardNote(_ preset: MigrationTargetPreset) -> String {
        switch preset {
        case .apple:
            return "安卓实况、静态 HDR 与荣耀/华为 JPEG 连拍"
        case .honorToGoogle:
            return "仅本地文件；不支持 HEIC、相册或连拍"
        case .googleToHonor:
            return "仅本地文件；不支持 HEIC、相册或连拍"
        default:
            return "Apple 实况 · 静态 HDR · 不支持连拍"
        }
    }
    private func directionIconBadge(_ symbol: String, size: CGFloat, selected: Bool) -> some View {
        Image(systemName:symbol)
            .font(.system(size:size * 0.46,weight:.medium))
            .foregroundColor(InterfaceStyle.accent)
            .frame(width:size,height:size)
            .background(InterfaceStyle.accent.opacity(selected ? 0.18 : 0.11))
            .cornerRadius(InterfaceStyle.controlRadius)
    }
    private func directionSymbol(for preset: MigrationTargetPreset) -> String {
        if preset == .apple { return "photo.on.rectangle" }
        if preset == .googleToHonor || preset == .honorToGoogle { return "arrow.left.arrow.right" }
        return "iphone"
    }
    private func directionCardTitle(_ preset: MigrationTargetPreset) -> String {
        if preset == .apple { return "安卓 → Apple" }
        if preset == .googleToHonor { return "Google → 荣耀" }
        if preset == .honorToGoogle { return "荣耀 → Google" }
        if preset == .google { return "Google / 通用" }
        return preset.vendor.title
    }
    private var directionSummary: some View {
        ScrollView {
            VStack(alignment:.leading,spacing:12) {
                Text(AppText.text(model.migrationTargetConfirmed ? "已选方向" : "先选择转换方向")).font(.headline)
                if model.migrationTargetConfirmed {
                    VStack(alignment:.leading,spacing:10) {
                        HStack(alignment:.center,spacing:10) {
                            directionIconBadge(directionSymbol(for:model.migrationTarget),size:28,selected:true)
                            VStack(alignment:.leading,spacing:4) {
                                Text(AppText.text(model.migrationTarget.title))
                                    .font(.callout.weight(.semibold)).foregroundColor(.primary)
                                    .fixedSize(horizontal:false,vertical:true)
                                if Self.isExperimentalDirection(model.migrationTarget) {
                                    DirectionBadge(title:"实验",style:.muted)
                                }
                            }
                        }
                        Divider()
                        VStack(alignment:.leading,spacing:4) {
                            Text(AppText.text("可导入范围")).font(.caption.weight(.medium)).foregroundColor(.secondary)
                            Text(AppText.text(model.importScopeDescription))
                                .font(.caption).foregroundColor(.secondary).fixedSize(horizontal:false,vertical:true)
                        }
                    }
                    .padding(12).frame(maxWidth:.infinity,alignment:.leading)
                    .background(InterfaceStyle.canvas)
                    .cornerRadius(InterfaceStyle.photoRadius)
                    .overlay(RoundedRectangle(cornerRadius:InterfaceStyle.photoRadius)
                        .stroke(InterfaceStyle.separator,lineWidth:0.5))
                } else {
                    HStack(alignment:.top,spacing:8) {
                        Image(systemName:"arrow.left.circle").foregroundColor(InterfaceStyle.accent).padding(.top,1)
                        Text(AppText.text("在左侧选择来源与目标。导入入口会按此方向开放，照片特性在导入后单独选择。"))
                            .font(.caption).foregroundColor(.secondary).fixedSize(horizontal:false,vertical:true)
                    }
                    .padding(12).frame(maxWidth:.infinity,alignment:.leading)
                    .background(InterfaceStyle.canvas)
                    .cornerRadius(InterfaceStyle.photoRadius)
                    .overlay(RoundedRectangle(cornerRadius:InterfaceStyle.photoRadius)
                        .stroke(InterfaceStyle.separator,lineWidth:0.5))
                }
                if !model.sources.isEmpty {
                    HStack(alignment:.top,spacing:6) {
                        Image(systemName:"arrow.triangle.2.circlepath").font(.caption).foregroundColor(.secondary).padding(.top,1)
                        Text(AppText.text("更改方向后复用有效解析，重新检查适用范围；保留来源和勾选，不兼容项会说明原因。"))
                            .font(.caption).foregroundColor(.secondary).fixedSize(horizontal:false,vertical:true)
                    }
                }
            }.padding(12).frame(maxWidth:.infinity,alignment:.leading)
        }
    }
    private var resultSidebar: some View {
        ScrollView {
            VStack(alignment:.leading,spacing:12) {
                Text(AppText.text(executionActive ? "正在执行" : "本轮结果")).font(.headline)
                ResultStatusText(progressState:model.progressState)
                if let report = model.report {
                    Text(AppText.text(report.summary)).font(.caption).foregroundColor(.secondary)
                }
                if !model.deliverySummary.isEmpty {
                    Text(AppText.text(model.deliverySummary)).font(.caption).foregroundColor(.secondary)
                }
                if model.canOpenOutput { Button(AppText.text("打开输出文件夹"),action:actions.openOutput) }
                if model.report != nil { Button(AppText.text("查看完整报告"),action:actions.showReport) }
                Text(AppText.text("文件生成、原样输出与图库交付分别记录；可以从结果菜单重试交付。"))
                    .font(.caption).foregroundColor(.secondary)
            }.frame(maxWidth:.infinity,alignment:.leading).padding(12)
        }
    }
    @ViewBuilder private var primaryAction: some View {
        if model.isBusy || model.sharing {
            Button(action:model.stop) {
                Label(AppText.text(model.phase == .stopping ? "停止中" : "停止"),systemImage:"stop.fill")
                    .frame(maxWidth:.infinity)
            }.disabled(!model.canStop).recordLayout("primary-action").accessibilityIdentifier("stop-button")
        } else {
            Button(action:advance) {
                // The narrow sidebar (264 pt) truncated longer localized titles.
                Text(AppText.text(primaryActionTitle)).lineLimit(1).minimumScaleFactor(0.85).frame(maxWidth:.infinity)
            }.buttonStyle(.borderedProminent).tint(InterfaceStyle.accent)
                .foregroundColor(InterfaceStyle.accentForeground)
                .disabled(!canAdvance).recordLayout("primary-action")
                .accessibilityIdentifier(model.workspaceStep == .preview ? "convert-button" : "workflow-next")
                .popover(isPresented:$showingOutputChoices,arrowEdge:.trailing) { outputLocationChoices }
        }
    }
    private var outputLocationChoices: some View {
        let availability = OutputDestinationAvailability(settings: model.settings)
        return VStack(alignment:.leading,spacing:4) {
            outputChoice("相册",symbol:"photo.on.rectangle",destination:.photos).disabled(!availability.allowsPhotos)
            outputChoice("文件夹",symbol:"folder",destination:.folder)
            outputChoice("相册和文件夹",symbol:"square.stack",destination:.folderAndPhotos).disabled(!availability.allowsPhotos)
            if availability.allowsShare || availability.allowsFolderAndShare {
                Divider()
                if availability.allowsShare { outputChoice("共享菜单",symbol:"square.and.arrow.up",destination:.share) }
                if availability.allowsFolderAndShare { outputChoice("文件夹和共享菜单",symbol:"square.and.arrow.up.on.square",destination:.folderAndShare) }
            }
            if !availability.allowsPhotos {
                Text(AppText.text(OutputDestinationAvailability.photosUnavailableNote)).font(.caption).foregroundColor(.secondary)
                    .fixedSize(horizontal:false,vertical:true).padding(.top,2)
            }
        }.padding(8).frame(width:240)
    }
    private func outputChoice(_ title: String, symbol: String, destination: OutputDestination) -> some View {
        Button {
            showingOutputChoices = false
            DispatchQueue.main.asyncAfter(deadline:.now()+0.15) {
                actions.chooseDestination(destination)
            }
        } label: {
            Label(AppText.text(title),systemImage:symbol).frame(maxWidth:.infinity,alignment:.leading)
                .padding(.horizontal,8).padding(.vertical,7).contentShape(Rectangle())
        }.buttonStyle(.plain)
    }
    private var canAdvance: Bool {
        switch model.workspaceStep {
        case .direction: return model.migrationTargetConfirmed && !executionActive
        case .importPhotos: return canContinueImport
        case .conversion: return model.canReviewMigration
        case .preview: return !model.outputIsChosen ? model.canReviewMigration : model.canApproveMigration
        case .results: return !model.isBusy && !model.sharing
        }
    }
    private func advance() {
        guard canAdvance else { return }
        switch model.workspaceStep {
        case .direction: model.workspaceStep = .importPhotos
        case .importPhotos: model.workspaceStep = .conversion
        case .conversion: model.workspaceStep = .preview
        case .preview:
            if !model.outputIsChosen { showingOutputChoices = true; return }
            model.approveMigrationReview()
            if model.reviewedMigration != nil { model.workspaceStep = .results }
        case .results: model.workspaceStep = .importPhotos
        }
    }
    private var primaryActionTitle: String {
        switch model.workspaceStep {
        case .direction: return "导入照片"
        case .importPhotos: return "选择转换特性"
        case .conversion: return "预览导出"
        case .preview:
            if !model.outputIsChosen { return "选择输出位置…" }
            if model.migrationReadyItems.isEmpty && model.unconvertedExport != .none {
                return "原样导出 \(model.migrationUnconvertedItems.count) 张"
            }
            return "开始执行 \(model.migrationReadyItems.count) 张"
        case .results: return "返回导入照片"
        }
    }
    private var primaryActionHint: String {
        if executionActive { return model.phase == .stopping ? "等待安全停止" : "任务已冻结，可只读浏览前面的步骤" }
        if model.hasExplicitSelection && model.selectedIDs.isEmpty { return "已选 0 张，请重新勾选照片" }
        switch model.workspaceStep {
        case .direction: return model.migrationTargetConfirmed ? "方向已选，下一步导入照片" : "请选择左侧的方向卡片"
        case .importPhotos:
            if model.isBusy { return "正在识别来源，请稍候" }
            return model.items.isEmpty ? "添加照片后选择本轮范围" : "本轮 \(model.migrationScopeItems.count) 张，筛选不改变选择"
        case .conversion:
            return model.isTimeOnlyWorkspace ? "仅补缺照片时间；原照片格式保持不变" : "只选择本轮处理特性，转换方向在第一步更改"
        case .preview:
            if !model.outputIsChosen { return "请选择本轮输出位置" }
            if model.unconvertedExport != .none && (model.unconvertedExport == .separateLocation || model.settings.destination.usesCache) && model.unconvertedOutput == nil { return "请选择原样导出目录" }
            return "按本轮就绪范围执行，预估不代表实际成功"
        case .results: return "保留本轮结果，可返回查看照片"
        }
    }
    private var addButton: some View {
        SourceMenuButton(requested:$model.sourceMenuRequested,disabled:!model.canImportSources,
            title:model.sources.isEmpty ? "添加照片" : "添加来源…",details:model.sources.map(\.path).joined(separator:"\n"),
            hasSources:!model.sources.isEmpty,prominentWhenEmpty:true,allowsLibrary:model.canImportFromLibrary,
            addFiles:actions.chooseSources,addLibrary:actions.importPhotos)
            .frame(maxWidth:.infinity).frame(height:24).recordLayout("add-button")
    }
    private var resultMenu: some View {
        Menu {
            Button(AppText.text("导出结果到其他位置…"),action:actions.exportResults)
                .disabled(!model.resultExportAvailable || model.isBusy || model.sharing)
                .accessibilityIdentifier("export-results-button")
            if model.shareReady { Button(AppText.text("共享完整结果…"),action:actions.shareResults).disabled(model.isBusy || model.sharing) }
            Button(AppText.text("打开输出文件夹"),action:actions.openOutput).disabled(!model.canOpenOutput).help(AppText.text(model.outputOpenHelp))
            if model.report != nil { Button(AppText.text("处理报告…"),action:actions.showReport).disabled(model.isBusy) }
            Divider()
            Button(AppText.text("最近结果与交付…"),action:actions.recentResults).disabled(model.isBusy || model.sharing)
            if model.libraryMonitoring { Button(AppText.text("停止图库监测"),action:actions.toggleLibraryMonitoring).disabled(model.isBusy) }
            Divider()
            Link(UserGuide.title(for:locale),destination:UserGuide.url(for:locale))
        } label: { Image(systemName:"checkmark.rectangle.stack") }
            .menuStyle(.borderlessButton).fixedSize()
            .help(AppText.text(resultMenuHelp))
            .accessibilityLabel(AppText.text("结果与交付"))
            .recordLayout("workspace-more-menu")
    }
    private var resultMenuHelp: String {
        let summary = !model.deliverySummary.isEmpty ? model.deliverySummary : model.report?.summary ?? ""
        return (summary.isEmpty ? "" : summary + "\n") + "导出、共享、打开输出、处理报告与最近结果；不重新转换"
    }
    private var sourceSidebar: some View {
        ScrollView {
            VStack(alignment:.leading,spacing:10) {
              Group {
                HStack {
                    Text(AppText.text("来源")).font(.headline)
                    Spacer(minLength:0)
                    sourceMenu
                }
                addButton
                if !model.sources.isEmpty {
                    Button(role:.destructive,action:actions.clearSources) { Label(AppText.text("清空所有来源"),systemImage:"trash") }
                        .disabled(!model.canAppendSources).help(AppText.text("只清空本轮列表，不删除原片"))
                }
                if !model.sources.isEmpty {
                    Text(AppText.text("\(model.sources.count) 个入口 · \(model.items.count) 张")).font(.caption).foregroundColor(.secondary)
                }
                if model.sources.isEmpty {
                    Text(AppText.text("添加文件、文件夹或图库照片，也可直接拖进左侧照片区"))
                        .font(.caption).foregroundColor(.secondary).fixedSize(horizontal:false,vertical:true)
                } else {
                    sidebarButton("全部来源",symbol:"square.stack",selected:model.migrationSource == nil) { model.migrationSource = nil }
                }
                LazyVStack(alignment:.leading,spacing:4) {
                    ForEach(model.sources,id:\.path) { source in
                        sidebarButton(source.lastPathComponent,symbol:"folder",selected:model.migrationSource == source.path,verbatim:true) { model.migrationSource = source.path }
                            .help(source.path)
                    }
                }
              }
            }.frame(maxWidth:.infinity,alignment:.leading).padding(12)
        }
        .safeAreaInset(edge:.bottom,spacing:0) {
            if model.libraryMonitoring {
                VStack(alignment:.leading,spacing:6) {
                    Divider()
                    Label(AppText.text("正在监测图库"),systemImage:"photo.on.rectangle").font(.caption).foregroundColor(.secondary)
                    if !model.librarySummary.isEmpty {
                        Text(model.librarySummary).font(.caption).lineLimit(3).help(model.librarySummary)
                    }
                    Button(AppText.text("停止监测"),action:actions.toggleLibraryMonitoring).disabled(model.isBusy).controlSize(.small)
                }.padding([.horizontal,.bottom],12).background(InterfaceStyle.content)
            }
        }
        .background(InterfaceStyle.content).recordLayout("source-sidebar")
    }
    private var sourceMenu: some View {
        Menu {
            Button(AppText.text("重新检查来源")) { model.rescan() }.disabled(!model.canRescan)
            Divider()
            Button(AppText.text("清空来源与列表"),role:.destructive,action:actions.clearSources)
                .disabled(model.sources.isEmpty || model.isBusy || model.sharing)
        } label: { Image(systemName:"ellipsis.circle") }
            .menuStyle(.borderlessButton).fixedSize().help(AppText.text("重新检查或清空来源"))
            .accessibilityLabel(AppText.text("来源操作")).accessibilityIdentifier("source-more-menu")
    }
    private func sidebarButton(_ title: String, symbol: String, selected: Bool, verbatim: Bool = false, action: @escaping () -> Void) -> some View {
        Button(action:action) {
            Label(verbatim ? title : AppText.text(title),systemImage:symbol).font(.callout).lineLimit(1).truncationMode(.middle)
                .frame(maxWidth:.infinity,alignment:.leading).padding(.horizontal,7).padding(.vertical,6)
                .background(selected ? InterfaceStyle.selection : .clear).cornerRadius(InterfaceStyle.controlRadius)
        }.buttonStyle(.plain).accessibilityAddTraits(selected ? .isSelected : [])
    }
}

private struct DirectionCardButton<Content: View>: View {
    let preset: MigrationTargetPreset
    let selected: Bool
    let disabled: Bool
    let action: () -> Void
    @ViewBuilder let content: () -> Content
    @State private var hovering = false

    private var backgroundColor: Color {
        if selected { return InterfaceStyle.selection }
        if hovering && !disabled { return InterfaceStyle.accent.opacity(0.06) }
        return InterfaceStyle.content
    }
    private var borderColor: Color {
        if selected { return InterfaceStyle.accent }
        if hovering && !disabled { return InterfaceStyle.accent.opacity(0.45) }
        return InterfaceStyle.separator
    }
    private var borderWidth: CGFloat {
        if selected { return 2 }
        if hovering && !disabled { return 1 }
        return 0.5
    }

    var body: some View {
        Button(action:action) {
            content()
                .background(backgroundColor)
                .cornerRadius(InterfaceStyle.photoRadius)
                .overlay(RoundedRectangle(cornerRadius:InterfaceStyle.photoRadius)
                    .stroke(borderColor,lineWidth:borderWidth))
                .contentShape(RoundedRectangle(cornerRadius:InterfaceStyle.photoRadius))
        }
        .buttonStyle(.plain)
        .disabled(disabled)
        .onHover { hovering = $0 }
        .transaction { $0.animation = nil }
        .help(AppText.text(preset.detail))
        .accessibilityLabel(AppText.text(preset.title))
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityIdentifier("direction-card-" + preset.rawValue)
        .recordLayout("direction-card-" + preset.rawValue)
    }
}

private struct DirectionBadge: View {
    enum Style { case standard, muted }
    let title: String
    let style: Style

    var body: some View {
        Text(AppText.text(title))
            .font(.caption2.weight(.medium))
            .foregroundColor(style == .muted ? .secondary : .primary.opacity(0.82))
            .lineLimit(1)
            .padding(.horizontal,7).padding(.vertical,2.5)
            .background(style == .muted ? InterfaceStyle.canvas.opacity(0.7) : InterfaceStyle.canvas)
            .cornerRadius(5)
            .overlay(RoundedRectangle(cornerRadius:5)
                .stroke(InterfaceStyle.separator.opacity(style == .muted ? 0.65 : 0.9),lineWidth:0.5))
    }
}

private struct WorkflowStepButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.opacity(configuration.isPressed ? 0.75 : 1)
    }
}

struct UnconvertedExportControl: View {
    @ObservedObject var model: WorkspaceModel
    let actions: WorkspaceActions
    var showsToggle = true
    var showsLocation = true
    private var enabled: Binding<Bool> {
        Binding(get:{ model.unconvertedExport != .none },set:{ value in
            model.unconvertedExport = value ? model.unconvertedExportLocation : .none
        })
    }
    private var location: Binding<UnconvertedExportChoice> {
        Binding(get:{ model.unconvertedExportLocation },set:{ value in
            model.unconvertedExportLocation = value
            if model.unconvertedExport != .none { model.unconvertedExport = value }
        })
    }
    var body: some View {
        VStack(alignment:.leading,spacing:7) {
            if showsToggle {
                Toggle(AppText.text("输出未修改的照片"),isOn:enabled).toggleStyle(.checkbox)
                    .accessibilityIdentifier("unconverted-export-toggle")
                    .recordLayout("unconverted-export-toggle")
            }
            if showsLocation && model.unconvertedExport != .none {
                let needsSeparateFolder = model.settings.destination.usesCache || model.unconvertedExport == .separateLocation
                VStack(alignment:.leading,spacing:7) {
                    if !model.settings.destination.usesCache {
                        Picker(AppText.text("原样导出位置"),selection:location) {
                            Text(AppText.text("导出到相同位置")).tag(UnconvertedExportChoice.sameLocation)
                            Text(AppText.text("导出到不同位置")).tag(UnconvertedExportChoice.separateLocation)
                        }.labelsHidden().frame(maxWidth:.infinity,alignment:.leading).accessibilityIdentifier("unconverted-export-location")
                    }
                    if needsSeparateFolder {
                        Button(AppText.text("选择目录…"),action:actions.chooseUnconvertedOutput).accessibilityIdentifier("unconverted-export-folder")
                            .recordLayout("unconverted-export-folder")
                    }
                }
                Text(AppText.text(needsSeparateFolder ? model.unconvertedOutput?.path ?? (model.settings.destination.usesCache ? "仅输出到相册或共享菜单时，未修改照片需选择导出文件夹" : "请选择不同的原文件导出目录") : "使用本次转换的输出位置。原样导出单独计数。"))
                    .font(.caption).foregroundColor(.secondary).lineLimit(2).truncationMode(.middle)
                    .textSelection(.enabled).help(AppText.text(model.unconvertedOutput?.path ?? "原样导出不会计为转换成功"))
            }
        }.font(.callout).disabled(model.isBusy || model.sharing).accessibilityIdentifier("unconverted-export-options")
            .recordLayout("unconverted-export-options")
    }
}

private struct WorkspaceTaskFeedbackKey: EnvironmentKey {
    static let defaultValue = AnyView(EmptyView())
}

extension EnvironmentValues {
    var workspaceTaskFeedback: AnyView {
        get { self[WorkspaceTaskFeedbackKey.self] }
        set { self[WorkspaceTaskFeedbackKey.self] = newValue }
    }
}

private struct ResultStatusText: View {
    @ObservedObject var progressState: WorkspaceProgressState
    var body: some View {
        Text(AppText.text(progressState.status)).font(.callout).fixedSize(horizontal:false,vertical:true)
    }
}

private struct WorkspaceTaskFeedback: View {
    @ObservedObject var model: WorkspaceModel
    @ObservedObject var progressState: WorkspaceProgressState
    let actions: WorkspaceActions
    let showError: () -> Void
    @State private var completionVisible = false
    @State private var completionGeneration = UUID()

    private var hasError: Bool { model.errorMessage?.isEmpty == false }
    private var hasFailures: Bool { (model.report?.counts["failed"] ?? 0) > 0 }
    private var visible: Bool {
        model.isBusy || model.sharing || hasError || hasFailures || completionVisible ||
        model.phase == .stopped || model.phase == .failed || model.notice != nil ||
        model.libraryMonitoring || !model.deliverySummary.isEmpty || !model.librarySummary.isEmpty
    }
    private var busy: Bool { model.isBusy || model.sharing }
    private var message: String {
        if hasError { return model.errorMessage ?? "任务未完成" }
        if busy { return model.sharing ? "正在共享…" : progressState.status }
        if let notice = model.notice { return notice }
        if hasFailures { return "已完成，部分照片需要检查" }
        if !model.deliverySummary.isEmpty { return model.deliverySummary }
        if model.phase == .stopped || model.phase == .failed { return progressState.status }
        if completionVisible { return model.report?.summary ?? progressState.status }
        if model.libraryMonitoring { return "正在监测图库" }
        return model.librarySummary
    }
    private var secondaryMessage: String {
        if model.sharing { return "正在处理共享内容" }
        if !progressState.currentFile.isEmpty { return progressState.currentFile }
        switch model.phase {
        case .scanning: return "正在识别照片"
        case .stopping: return "正在结束当前处理"
        case .awaitingDecision: return "请确认已有输出的处理方式"
        case .delivering: return "正在保存处理结果"
        case .library: return "正在读取图库资源"
        default: return "正在准备照片"
        }
    }
    private var statusSymbol: String {
        if hasError || hasFailures { return "exclamationmark.circle" }
        if busy { return "arrow.triangle.2.circlepath" }
        if model.phase == .completed { return "checkmark.circle" }
        if model.phase == .stopped { return "stop.circle" }
        return "info.circle"
    }

    var body: some View {
        Group {
            if visible {
                VStack(alignment:.leading,spacing:6) {
                    HStack(spacing:8) {
                        Label {
                            Text(AppText.text(message)).foregroundColor(hasError ? .red : .secondary)
                        } icon: {
                            Image(systemName:statusSymbol)
                                .foregroundColor(hasError ? .red : model.phase == .completed && !hasFailures ? .green : .secondary)
                        }.lineLimit(1).help(AppText.text(message))
                            .id(model.phase).transition(.opacity).subtleAnimation(model.phase)
                        Spacer(minLength:8)
                        if busy, let progress = progressState.progress {
                            Text(AppText.text("\(Int((min(1,max(0,progress)) * 100).rounded()))%"))
                                .monospacedDigit().foregroundColor(.secondary)
                        }
                        if hasError { Button(AppText.text("查看原因"),action:showError) }
                        else if hasFailures { Button(AppText.text("查看报告"),action:actions.showReport).disabled(model.isBusy) }
                    }.font(.callout)
                    if busy {
                        taskProgress
                        Text(AppText.text(secondaryMessage)).font(.caption).foregroundColor(.secondary)
                            .lineLimit(1).truncationMode(.middle).help(AppText.text(secondaryMessage))
                            .transaction { $0.animation = nil }
                    }
                }
                .padding(.horizontal,16).padding(.vertical,8)
                .frame(maxWidth:.infinity,minHeight:busy ? 60 : 36,alignment:.leading)
                .background(InterfaceStyle.content)
                .recordLayout("task-feedback")
                .transition(.opacity)
            }
        }
        .subtleAnimation(visible,duration:0.18)
        .subtleAnimation(busy,duration:0.18)
        .onChange(of:model.phase) { phase in
            let generation = UUID(); completionGeneration = generation
            completionVisible = phase == .completed
            if completionVisible {
                DispatchQueue.main.asyncAfter(deadline:.now() + 3.5) {
                    if completionGeneration == generation { completionVisible = false }
                }
            }
        }
    }

    private var taskProgress: some View {
        Group {
            if let progress = progressState.progress {
                ProgressView(value:min(1,max(0,progress))).progressViewStyle(.linear)
                    .subtleAnimation(progress,duration:0.10)
            } else { ProgressView().progressViewStyle(.linear) }
        }
        .frame(height:6).tint(InterfaceStyle.accent)
        .accessibilityLabel(AppText.text("任务进度"))
        .recordLayout("task-progress")
    }
}

// MARK: - Window chrome
// The window draws its content under a transparent title bar. The canvas and
// sidebar headers take the title bar's row, so they need its height and the
// space the traffic lights occupy, measured from the live window.
final class WindowChrome: ObservableObject {
    static let fallbackHeight: CGFloat = 28
    @Published private(set) var barHeight: CGFloat = fallbackHeight
    @Published private(set) var leadingInset: CGFloat = 78
    private var windowedLeading: CGFloat = 78

    func update(_ window: NSWindow, fullScreen: Bool? = nil) {
        let full = fullScreen ?? window.styleMask.contains(.fullScreen)
        // Title bar plus any (empty) toolbar, in points, as the window lays it out.
        let titlebar = window.frame.height - window.contentLayoutRect.height
        if !full, titlebar > 1 { set(\.barHeight, max(Self.fallbackHeight, titlebar.rounded())) }
        if let zoom = window.standardWindowButton(.zoomButton), !zoom.isHidden, zoom.superview != nil, !full {
            let frame = zoom.convert(zoom.bounds, to: nil)
            if frame.maxX > 0 { windowedLeading = (frame.maxX + 14).rounded() }
        }
        // Full screen hides the traffic lights; the header keeps its row height.
        set(\.leadingInset, full ? 12 : windowedLeading)
    }
    private func set(_ key: ReferenceWritableKeyPath<WindowChrome, CGFloat>, _ value: CGFloat) {
        if self[keyPath: key] != value { self[keyPath: key] = value }
    }
}

// Empty header space behaves like a title bar: drag moves the window and a
// double-click follows the system "double-click a window's title bar" setting.
struct WindowDragArea: NSViewRepresentable {
    func makeNSView(context: Context) -> NSView { WindowDragView() }
    func updateNSView(_ view: NSView, context: Context) {}
}

final class WindowDragView: NSView {
    override var mouseDownCanMoveWindow: Bool { true }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func mouseDown(with event: NSEvent) {
        guard let window else { return super.mouseDown(with: event) }
        if event.clickCount == 2 {
            switch UserDefaults.standard.string(forKey: "AppleActionOnDoubleClick") {
            case "Minimize": window.performMiniaturize(nil)
            case "None": break
            default: window.performZoom(nil)
            }
            return
        }
        window.performDrag(with: event)
    }
}
