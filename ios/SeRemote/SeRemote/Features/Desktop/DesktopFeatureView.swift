import SwiftUI
import UIKit

/// The single remote-control session: canvas above, one input deck below. From
/// 900 pt on they sit side by side. Fullscreen shows the same canvas and opens
/// the same dialogs, all on the one `DesktopSocket` the session owns.
struct DesktopFeatureView: View {
    let session: WorkspaceSession
    let isSelected: Bool
    let onBack: () -> Void
    @Environment(AppSettings.self) private var settings
    @Environment(\.remoteDeviceLink) private var deviceLink
    @Environment(\.sePalette) private var palette
    @Environment(\.seThemeMode) private var theme
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    @State private var keyboardVisible = false
    @State private var keyboardFunctionLayer = false
    @State private var trackpadExpanded = true
    @State private var deckCollapsed = false
    @AppStorage("se.desktop.keyboardMode") private var keyboardModeRaw = DesktopKeyboardMode.computer.rawValue
    @AppStorage(DesktopQualityPreset.storageKey) private var qualityPresetRaw = DesktopQualityPreset.balanced.rawValue
    @AppStorage("se.desktop.canvasFill") private var canvasFill = false
    @AppStorage("se.desktop.shortcutBar") private var shortcutBarEnabled = true
    @AppStorage("se.desktop.inertialScroll") private var inertialScrollEnabled = true
    @AppStorage("se.desktop.loupeEnabled") private var loupeEnabled = true
    @AppStorage("se.desktop.showKeyboardOnOpen") private var showKeyboardOnOpen = false
    @AppStorage("se.desktop.dictationButtonVisible") private var dictationButtonVisible = true
    @State private var helpVisible = false
    @State private var moreVisible = false
    @State private var keyboardSwitcherPresented = false
    @State private var sleepConfirmVisible = false
    @State private var dictationVisible = false
    @State private var audioEnabled = false
    @State private var screenshotBusy = false
    @State private var screenshotError: String?
    @State private var shotFlowImage: UIImage?
    @State private var uploadOrigin: DesktopUploadOrigin?
    /// Runs once More has closed, so it can open another dialog.
    @State private var afterMore: (() -> Void)?
    @State private var deckWidth: CGFloat = 0
    @AppStorage(RemoteControlPreferences.startInControlKey) private var startInControl = true
    /// True until this visit has entered control once or the user chose Watch.
    @State private var armsControl = true
    @State private var isVisible = false
    @State private var previousIdleTimerDisabled = false
    @State private var didApplyKeyboardOnOpen = false
    // Fullscreen / landscape automation
    @State private var fullscreenPresented = false
    @State private var fullscreenAutomation = DesktopFullscreenAutomationState()
    @State private var fullscreenOptOut = false
    /// Entered by rotating, so rotating back leaves it again.
    @State private var fullscreenAutomatic = false
    /// Orientation seen by the cover; the page below it is off screen.
    @State private var fullscreenLandscape = false
    @State private var fullscreenTrackpad = false
    @State private var stripExpanded = false
    @State private var trackpadLocked = false
    @State private var trackpadFingerMode = DesktopTrackpadFingerMode.single
    // Session override does not rewrite the saved loupe preference.
    @State private var loupeSessionOverride: Bool?

    @State private var pointer = DesktopPointerController()
    @State private var dictation = DesktopDictationController()
    @State private var audio = DesktopAudioPlaybackEngine()

    private var socket: DesktopSocket { session.desktopSocket }
    private var keyboardMode: DesktopKeyboardMode {
        DesktopKeyboardMode(rawValue: keyboardModeRaw) ?? .computer
    }
    private var qualityPreset: DesktopQualityPreset {
        DesktopQualityPreset.stored(qualityPresetRaw)
    }
    /// Portrait always opens fitted to the full Mac width (a 16:10 display in a
    /// tall portrait stage would otherwise crop 60% of the screen if landscape
    /// Fill was previously toggled). Pinching zooms freely and pans anywhere.
    private var contentMode: DesktopCanvasContentMode { (canvasFill && isLandscape) ? .fill : .fit }
    private var isLandscape: Bool { verticalSizeClass == .compact }
    private var phoneKeyboardVisibleBinding: Binding<Bool> {
        Binding(
            get: {
                DesktopKeyboardBridgePolicy.portraitBridgeActive(
                    keyboardVisible: keyboardVisible,
                    mode: keyboardMode,
                    acceptsInput: acceptsInput,
                    fullscreenPresented: fullscreenPresented
                )
            },
            set: { desired in
                if desired {
                    requestControl(true)
                    if acceptsInput {
                        keyboardModeRaw = DesktopKeyboardMode.phone.rawValue
                        keyboardVisible = true
                    }
                } else if DesktopKeyboardBridgeDismissalPolicy.shouldHideKeyboard(
                    currentMode: keyboardMode,
                    fullscreenPresented: fullscreenPresented,
                    switcherPresented: keyboardSwitcherPresented
                ) {
                    // Ignore resignFirstResponder callbacks triggered while switching to `.computer`,
                    // handing off to fullscreen, or presenting the keyboard switcher popover.
                    keyboardVisible = false
                }
            }
        )
    }
    private var allowsView: Bool { deviceLink?.allows("screen.view") ?? true }
    private var allowsControl: Bool { deviceLink?.allows("screen.control") ?? true }
    private var streaming: Bool { socket.state == .streaming }
    private var canEnableControl: Bool { controlSwitchModel.canEnable }
    private var acceptsInput: Bool { controlSwitchModel.isOn }
    private var hostBlocksInput: Bool { socket.hostState?.blocksFrames == true }
    private var updatesFreshness: Bool {
        isSelected && isVisible && socket.isVisible && scenePhase == .active && !fullscreenPresented
    }
    private var offersDictation: Bool { socket.capabilities?.dictation == true && dictationButtonVisible }
    private var canUpload: Bool { allowsControl && socket.controlEnabled }
    private var canTakeScreenshot: Bool {
        allowsView && socket.selectedDisplay != nil && socket.state != .revoked
            && socket.info?.supported != false && socket.info?.viewEnabled != false
            && socket.info?.permissions.screenRecording != false && !hostBlocksInput
    }

    /// Only one canvas exists at a time, so the pointer always belongs to the
    /// one on screen.
    @ViewBuilder private var pageCanvas: some View {
        if fullscreenPresented {
            Color.black
        } else {
            // The bottom inset keeps notices clear of the deck's grabber.
            canvasStage(contentMode: contentMode, insets: EdgeInsets(top: 0, leading: 0, bottom: 24, trailing: 0),
                        fresh: updatesFreshness)
        }
    }

    private func canvasStage(contentMode: DesktopCanvasContentMode, insets: EdgeInsets, fresh: Bool) -> some View {
        DesktopCanvasStageView(
            session: session,
            allowsView: allowsView,
            acceptsInput: acceptsInput,
            contentMode: contentMode,
            overlayInsets: insets,
            dragLocked: trackpadLocked,
            inertialScrollEnabled: inertialScrollEnabled,
            loupeEnabled: loupeSessionOverride ?? loupeEnabled,
            screenshotError: screenshotError,
            updatesFreshness: fresh,
            pointer: pointer,
            onInput: send,
            onKeyboard: toggleKeyboard,
            onLoupeToggle: { loupeSessionOverride = !(loupeSessionOverride ?? loupeEnabled) },
            onAutoSwitchDisplay: autoSwitchDisplay,
            onRetry: retryRemoteControl
        )
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private var sessionLayout: some View {
        GeometryReader { proxy in
            let size = proxy.size
            let wideSideBySide = size.width >= 900 && !isLandscape
            VStack(spacing: 0) {
                DesktopSessionChromeView(
                    session: session,
                    hostTitle: hostTitle,
                    qualityPreset: qualityPreset,
                    liveQualityPreset: DesktopLiveQualityPreset.stored(qualityPresetRaw),
                    controlSwitchModel: controlSwitchModel,
                    updatesFreshness: updatesFreshness,
                    onBack: leave,
                    onRequestControl: requestControl,
                    onRetry: retryRemoteControl
                )
                if wideSideBySide {
                    let deck = max(340, size.width * 0.38)
                    HStack(spacing: 0) {
                        pageCanvas
                        inputDeck(width: deck, totalHeight: size.height, sideBySide: true)
                            .frame(width: deck)
                    }
                } else {
                    pageCanvas
                    inputDeck(width: size.width, totalHeight: size.height, sideBySide: false)
                }
            }
            .frame(width: DesktopSessionMetrics.viewportHeight(size.width),
                   height: DesktopSessionMetrics.viewportHeight(size.height))
        }
        .foregroundStyle(palette.ink)
        .tint(palette.accent)
        .background(Color.black.ignoresSafeArea())
        .background(alignment: .bottomLeading) {
            // Native iOS system IME bridge in portrait/side-by-side mode. Lives
            // inside the active window hierarchy with a non-zero frame and
            // `point(inside:) == false` so `becomeFirstResponder()` always
            // succeeds on iOS 26 without intercepting any touches.
            DesktopKeyboardBridge(
                visible: phoneKeyboardVisibleBinding,
                enabled: acceptsInput && !fullscreenPresented,
                preserveVisibilityOnEndEditing: keyboardSwitcherPresented,
                modifiers: { socket.keyboard.activeModifiers },
                onControl: { socket.keyboard.tap(.control, at: ProcessInfo.processInfo.systemUptime) },
                onInput: send,
                onSwitchToComputerKeyboard: { switchKeyboardMode(to: .computer) }
            )
            .frame(width: 32, height: 32)
            .accessibilityHidden(!phoneKeyboardVisibleBinding.wrappedValue)
        }
        .onAppear {
            previousIdleTimerDisabled = UIApplication.shared.isIdleTimerDisabled
            isVisible = true
            updateIdleTimer()
            reconcileControl(reason: "view_appear")
            startControlOnEntry()
            if showKeyboardOnOpen, !didApplyKeyboardOnOpen {
                didApplyKeyboardOnOpen = true
                keyboardVisible = true
            }
        }
        .onChange(of: fullscreenPresented) { _, _ in
            releaseDragLock()
            stripExpanded = false
        }
        .onDisappear {
            isVisible = false
            keyboardSwitcherPresented = false
            keyboardVisible = false
            updateIdleTimer()
            // Presenting the fullscreen cover also makes its presenter
            // disappear. Socket visibility belongs to the selected shell tab.
            // A transient disappear suspends live input without erasing user intent.
            if !fullscreenPresented {
                suspendControlForTransientInterruption(reason: "view_disappear")
            }
        }
        .onChange(of: isSelected) { _, selected in
            if !selected {
                keyboardSwitcherPresented = false
                fullscreenPresented = false
                suspendControlForTransientInterruption(reason: "tab_deselected")
            } else {
                reconcileControl(reason: "tab_selected")
            }
            updateIdleTimer()
        }
    }

    private var sessionLifecycle: some View {
        sessionLayout
        .onChange(of: scenePhase) { _, phase in
            if phase != .active {
                suspendControlForTransientInterruption(
                    reason: phase == .background ? "scene_background" : "scene_inactive"
                )
            } else {
                reconcileControl(reason: "scene_active")
            }
            updateIdleTimer()
        }
        .onChange(of: acceptsInput) { _, enabled in
            if !enabled {
                keyboardSwitcherPresented = false
                keyboardVisible = false
                trackpadLocked = false
            }
        }
        .onChange(of: canEnableControl) { _, allowed in
            reconcileControl(reason: allowed ? "eligibility_restored" : "eligibility_lost")
            startControlOnEntry()
        }
        .onChange(of: socket.selectedDisplay) { _, _ in trackpadLocked = false }
        .onChange(of: socket.controlEnabled) { _, enabled in
            if !enabled { reconcileControl(reason: "host_control_disabled") }
        }
        .onChange(of: socket.state) { _, state in
            if state == .revoked || state == .streaming {
                reconcileControl(reason: state == .revoked ? "socket_revoked" : "stream_ready")
            }
        }
        .onChange(of: hostBlocksInput) { _, blocked in
            if blocked { reconcileControl(reason: "host_blocks_frames") }
        }
        .onChange(of: socket.issue) { _, issue in
            if issue != nil { reconcileControl(reason: "socket_issue") }
        }
        .onChange(of: allowsControl) { _, allowed in
            if !allowed { reconcileControl(reason: "device_control_denied") }
        }
    }

    private var sessionMedia: some View {
        sessionLifecycle
        .onAppear {
            // T14: Opus packets arrive on the transport queue; the engine owns
            // its own actor. The handler is detached on disappear.
            let engine = audio
            socket.setAudioPacketHandler { packet in
                engine.ingest(packet, nowMs: DesktopSocket.nowMs())
            }
        }
        .onDisappear {
            // The fullscreen cover hides this page but keeps the session.
            if !fullscreenPresented { socket.setAudioPacketHandler(nil) }
        }
        .onChange(of: socket.audioEpoch) { _, epoch in
            Task { await audio.setEpoch(epoch) }
        }
        .onChange(of: socket.isVisible) { _, visible in
            // Hidden, backgrounded or revoked: silence. Resume re-arms only if
            // the host still has audio enabled for this stream.
            Task { await audio.setEpoch(visible && scenePhase == .active ? socket.audioEpoch : nil) }
        }
        .onChange(of: scenePhase) { _, phase in
            Task { await audio.setEpoch(phase == .active ? socket.audioEpoch : nil) }
        }
        .onChange(of: hostBlocksInput) { _, blocked in
            if blocked {
                trackpadLocked = false
                Task { await audio.setEpoch(nil) }
            }
        }
    }

    private var sessionAutomation: some View {
        sessionMedia
        .onChange(of: isLandscape) { _, landscape in
            evaluateFullscreenAutomation(isLandscape: landscape)
        }
        .onChange(of: isVisible) { _, visible in
            if visible { evaluateFullscreenAutomation(isLandscape: isLandscape) }
        }
        .onChange(of: showsDialog) { _, open in
            if !open { evaluateFullscreenAutomation(isLandscape: isLandscape) }
        }
        .onChange(of: qualityPresetRaw) { _, raw in
            if socket.info?.streamFeatures?.contains("clarityV1") == true {
                socket.reconfigure(livePreset: DesktopLiveQualityPreset.stored(raw))
            } else {
                socket.reconfigure(preset: DesktopQualityPreset.stored(raw))
            }
        }
        .onChange(of: socket.clipboardNotice) { _, notice in
            guard notice != nil else { return }
            Task { @MainActor in
                try? await Task.sleep(for: .seconds(1.6))
                socket.clearClipboardNotice()
            }
        }
        .onChange(of: socket.lastActionResult) { _, result in
            guard let result, !result.ok else { return }
            if result.action == "set_audio", audioEnabled {
                // Host refused or stopped audio: mirror its state locally.
                audioEnabled = false
            }
        }
    }

    var body: some View {
        dialogs(sessionAutomation, fullscreen: false)
            .fullScreenCover(isPresented: $fullscreenPresented) {
                dialogs(fullscreenPage, fullscreen: true)
            }
    }

    private var fullscreenPage: some View {
        DesktopFullscreenPage(
            expanded: $stripExpanded,
            controlling: acceptsInput,
            showsShortcuts: acceptsInput && shortcutBarEnabled && !keyboardVisible,
            onInput: send,
            onLandscapeChange: fullscreenRotated
        ) { insets in
            canvasStage(contentMode: canvasFill ? .fill : .fit, insets: insets,
                        fresh: isSelected && socket.isVisible && scenePhase == .active)
        } bar: {
            HStack(spacing: 4) {
                fullscreenButton("chevron.backward", label: String(localized: "My Macs"),
                                 id: "desktop.fullscreen.back", action: leave)
                Spacer(minLength: 0)
                fullscreenButton("arrow.down.right.and.arrow.up.left", label: String(localized: "退出全屏"),
                                 id: "desktop.fullscreen.exitTop", action: exitFullscreen)
            }
        } tools: {
            // Not in the top bar: there they would cover the Mac's menu bar.
            DesktopControlSwitchView(model: controlSwitchModel, onRequest: requestControl, onRetry: retryRemoteControl)
            DesktopDisplayMenu(socket: socket)
            deckKeyboardControl(fullscreen: true)
            ForEach(DesktopDeckTool.allCases.filter { $0 != .more && ($0 != .dictation || offersDictation) }) { deckTool($0) }
            deckIconButton(
                systemImage: canvasFill ? "rectangle.arrowtriangle.2.inward" : "rectangle.arrowtriangle.2.outward",
                label: DesktopCanvasContentMode.fill.title, active: canvasFill, disabled: false,
                id: "desktop.fullscreen.fitFill"
            ) { canvasFill.toggle() }
            deckIconButton(
                systemImage: "command.square", label: String(localized: "Shortcut bar"),
                active: shortcutBarEnabled, disabled: false, id: "desktop.fullscreen.shortcuts"
            ) { shortcutBarEnabled.toggle() }
            deckTool(.more)
        } trackpad: {
            if fullscreenTrackpad, !keyboardDocked {
                DesktopTrackpadView(
                    displayID: socket.selectedDisplay,
                    enabled: acceptsInput && !hostBlocksInput,
                    locked: $trackpadLocked,
                    fingerMode: $trackpadFingerMode,
                    pointer: pointer,
                    height: 176,
                    onInput: send,
                    onSystemKey: { _ = socket.sendSystemKey($0) }
                )
                .frame(width: 240)
                .background(theme.sheetSurface.opacity(0.7), in: RoundedRectangle(cornerRadius: 14))
                .onDisappear(perform: releaseDragLock)
            }
        } keyboard: {
            if keyboardDocked {
                DesktopVirtualKeyboardView(
                    enabled: acceptsInput,
                    externalFunctionLayer: $keyboardFunctionLayer,
                    onInput: send,
                    onSwitchToPhoneKeyboard: { switchKeyboardMode(to: .phone) },
                    onHide: {
                        keyboardVisible = false
                        trackpadExpanded = true
                    },
                    sharedKeyboard: Bindable(socket).keyboard,
                    physical: socket.capabilities?.inputV2 == true
                )
                .background(theme.barSurface.ignoresSafeArea(edges: [.bottom, .horizontal]))
            }
        }
        .background(alignment: .bottomLeading) {
            DesktopKeyboardBridge(
                visible: fullscreenKeyboardBinding,
                enabled: acceptsInput,
                preserveVisibilityOnEndEditing: keyboardSwitcherPresented,
                modifiers: { socket.keyboard.activeModifiers },
                onControl: { socket.keyboard.tap(.control, at: ProcessInfo.processInfo.systemUptime) },
                onInput: send,
                onSwitchToComputerKeyboard: { switchKeyboardMode(to: .computer) }
            )
            .frame(width: 32, height: 32)
            .accessibilityHidden(!fullscreenKeyboardBinding.wrappedValue)
        }
    }

    private var fullscreenKeyboardBinding: Binding<Bool> {
        Binding(
            get: {
                fullscreenPresented && DesktopKeyboardBridgePolicy.fullscreenBridgeActive(
                    keyboardVisible: keyboardVisible, mode: keyboardMode, acceptsInput: acceptsInput)
            },
            set: { desired in
                if desired {
                    keyboardModeRaw = DesktopKeyboardMode.phone.rawValue
                    keyboardVisible = true
                } else if keyboardMode == .phone, !keyboardSwitcherPresented {
                    keyboardVisible = false
                }
            }
        )
    }

    private var fullscreenButtonFill: some View {
        Circle().fill(theme.sheetSurface.opacity(0.9)).frame(width: 36, height: 36)
    }

    private func fullscreenButton(_ image: String, label: String, id: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: image)
                .font(.system(size: 14, weight: .semibold))
                .foregroundStyle(palette.ink)
                .frame(width: 44, height: 44)
                .background { fullscreenButtonFill }
                .contentShape(Rectangle())
        }
        .buttonStyle(SePressable(scale: 0.94))
        .accessibilityLabel(label)
        .accessibilityIdentifier(id)
    }

    /// Everything the session can open. The page under a cover cannot present,
    /// so whichever of the two is on top does.
    private func dialogs(_ content: some View, fullscreen: Bool) -> some View {
        content
            .desktopUploadPicker(
                Binding(
                    get: { fullscreenPresented == fullscreen ? uploadOrigin : nil },
                    set: { if fullscreenPresented == fullscreen { uploadOrigin = $0 } }
                ),
                queue: session.desktopUploads
            )
            .sheet(isPresented: shown($helpVisible, fullscreen)) { helpSheet }
            .sheet(isPresented: shown($moreVisible, fullscreen), onDismiss: {
                let action = afterMore
                afterMore = nil
                action?()
            }) { moreSheet }
            .sheet(isPresented: shown($dictationVisible, fullscreen)) { dictationSheet }
            .sheet(isPresented: shown(Binding(
                get: { shotFlowImage != nil }, set: { if !$0 { shotFlowImage = nil } }
            ), fullscreen)) {
                if let image = shotFlowImage {
                    DesktopShotFlow(session: session, socket: socket, image: image) { shotFlowImage = nil }
                        .environment(settings)
                }
            }
            .alert(String(localized: "让这台 Mac 进入睡眠？"), isPresented: shown($sleepConfirmVisible, fullscreen)) {
                Button(String(localized: "睡眠"), role: .destructive) { _ = socket.sendSystemKey(.sleep) }
                Button(String(localized: "取消"), role: .cancel) {}
            } message: {
                Text(String(localized: "睡眠后此连接会暂停，直到 Mac 被唤醒。"))
            }
    }

    private func shown(_ flag: Binding<Bool>, _ fullscreen: Bool) -> Binding<Bool> {
        Binding(
            get: { flag.wrappedValue && fullscreenPresented == fullscreen },
            set: { if fullscreenPresented == fullscreen { flag.wrappedValue = $0 } }
        )
    }

    private var showsDialog: Bool {
        helpVisible || moreVisible || dictationVisible || sleepConfirmVisible || keyboardSwitcherPresented
            || shotFlowImage != nil || uploadOrigin != nil
    }

    /// Back to the list of Macs, from the page or from fullscreen.
    private func leave() {
        if fullscreenPresented {
            // This page already disappeared when the cover came up.
            fullscreenPresented = false
            socket.setAudioPacketHandler(nil)
            suspendControlForTransientInterruption(reason: "view_disappear")
            updateIdleTimer()
        }
        onBack()
    }

    // MARK: - Chrome

    private var hostTitle: String { deviceLink?.title ?? String(localized: "Remote Desktop") }

    private var controlSwitchModel: DesktopControlSwitch.Model {
        DesktopControlSwitch.model(
            deviceAllowed: allowsView && allowsControl,
            hostControlEnabled: socket.controlEnabled,
            accessibilityGranted: socket.info?.permissions.accessibility ?? false,
            selected: isSelected,
            foreground: scenePhase == .active,
            visible: socket.isVisible,
            streaming: streaming,
            hostState: socket.hostState,
            active: socket.controlActive
        )
    }

    // MARK: - Input deck

    private func inputDeck(width: CGFloat, totalHeight: CGFloat, sideBySide: Bool) -> some View {
        let showTrackpad = !deckCollapsed && trackpadExpanded
        let showKeyboard = !deckCollapsed && keyboardDocked
        let trackpadHeight: CGFloat = {
            if showKeyboard { return 118 }
            if sideBySide { return 200 }
            return min(192, max(124, totalHeight * 0.23))
        }()
        let deckShape = UnevenRoundedRectangle(
            topLeadingRadius: sideBySide ? 0 : 22,
            bottomLeadingRadius: 0,
            bottomTrailingRadius: 0,
            topTrailingRadius: sideBySide ? 0 : 22,
            style: .continuous
        )
        let deckFill = theme.isNight ? Color(hex: 0x171422) : palette.surface

        return VStack(spacing: 0) {
            if !sideBySide {
                HStack(spacing: 0) {
                    Spacer(minLength: 0)
                    Button {
                        withAnimation(reduceMotion ? nil : .easeOut(duration: 0.2)) {
                            deckCollapsed.toggle()
                        }
                    } label: {
                        Capsule()
                            .fill(palette.inkTertiary.opacity(0.38))
                            .frame(width: 36, height: 4)
                            .padding(.bottom, 9)
                            .frame(width: 120, height: 44, alignment: .bottom)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(Text(deckCollapsed ? String(localized: "Expand input deck") : String(localized: "Collapse input deck")))
                    .accessibilityIdentifier("desktop.deckGrabber")
                    Spacer(minLength: 0)
                }
                // The upper half of the touch target lies over the canvas.
                .padding(.top, -22)
            }

            deckToolbar(width: width)

            // Always mounted inside the deck so toggling keyboard or collapsing
            // the drawer never destroys a held drag lock (RV-008).
            let displayID = socket.selectedDisplay
            DesktopTrackpadView(
                displayID: displayID,
                enabled: acceptsInput && !hostBlocksInput,
                locked: $trackpadLocked,
                fingerMode: $trackpadFingerMode,
                pointer: pointer,
                height: showTrackpad ? trackpadHeight : DesktopSessionMetrics.minimumTrackpadHeight,
                onInput: send,
                onSystemKey: { _ = socket.sendSystemKey($0) }
            )
            .padding(.horizontal, 10)
            .padding(.bottom, showKeyboard ? 8 : 6)
            .frame(height: showTrackpad ? (trackpadHeight + (showKeyboard ? 8 : 6)) : 0, alignment: .top)
            .clipped()
            .opacity(showTrackpad ? 1 : 0)
            .allowsHitTesting(showTrackpad)
            .accessibilityHidden(!showTrackpad)

            if showKeyboard {
                DesktopVirtualKeyboardView(
                    enabled: acceptsInput,
                    embeddedInDeck: true,
                    externalFunctionLayer: $keyboardFunctionLayer,
                    onInput: send,
                    onSwitchToPhoneKeyboard: { switchKeyboardMode(to: .phone) },
                    onHide: {
                        withAnimation(reduceMotion ? nil : .easeOut(duration: 0.18)) {
                            keyboardVisible = false
                            trackpadExpanded = true
                        }
                    },
                    sharedKeyboard: Bindable(socket).keyboard,
                    physical: socket.capabilities?.inputV2 == true
                )
                .padding(.top, 2)
                .padding(.bottom, 4)
            }

            if sideBySide {
                Spacer(minLength: 0)
            }
        }
        .background(
            deckShape
                .fill(deckFill)
                .ignoresSafeArea(.container, edges: .bottom)
        )
        .overlay(alignment: .top) {
            deckShape
                .strokeBorder(palette.stroke.opacity(0.9), lineWidth: 0.8)
                .ignoresSafeArea(.container, edges: .bottom)
                .allowsHitTesting(false)
        }
        .animation(reduceMotion ? nil : .easeOut(duration: 0.2), value: showTrackpad)
        .animation(reduceMotion ? nil : .easeOut(duration: 0.2), value: showKeyboard)
        .onChange(of: width, initial: true) { _, width in deckWidth = width }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("desktop.inputDeck")
    }

    private func deckToolbar(width: CGFloat) -> some View {
        HStack(spacing: 0) {
            deckKeyboardControl(fullscreen: false)
            ForEach(DesktopDeckTool.visible(width: width, dictation: offersDictation)) { tool in
                Spacer(minLength: 0)
                deckTool(tool)
            }
        }
        .padding(.horizontal, DesktopDeckTool.horizontalPadding)
        .frame(height: 48)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("desktop.toolbar")
    }

    @ViewBuilder private func deckTool(_ tool: DesktopDeckTool) -> some View {
        switch tool {
        case .globe:
            deckIconButton(
                systemImage: "globe", label: String(localized: "输入法"),
                active: keyboardVisible && keyboardMode == .phone && acceptsInput,
                disabled: !canEnableControl && !acceptsInput, id: "desktop.deck.globe",
                action: togglePhoneKeyboard
            )
        case .paste:
            deckIconButton(
                systemImage: "doc.on.clipboard", label: String(localized: "Paste", table: "DesktopControl"),
                active: false, disabled: !acceptsInput, id: "desktop.toolbar.paste"
            ) {
                stripExpanded = false
                Task { await socket.pastePhoneClipboard() }
            }
        case .upload:
            Menu {
                DesktopUploadMenuItems { origin in
                    stripExpanded = false
                    uploadOrigin = origin
                }
            } label: {
                Image(systemName: "square.and.arrow.up")
                    .font(.system(size: 17, weight: .medium))
                    .foregroundStyle(canUpload ? palette.ink : palette.inkTertiary.opacity(0.5))
                    .frame(width: 44, height: 44)
                    .contentShape(Rectangle())
            }
            .disabled(!canUpload)
            .accessibilityLabel(String(localized: "Upload", table: "DesktopControl"))
            .accessibilityIdentifier("desktop.toolbar.upload")
        case .screenshot:
            Button {
                stripExpanded = false
                Task { await takeScreenshot() }
            } label: {
                Image(systemName: "viewfinder")
                    .font(.system(size: 17, weight: .semibold))
                    .foregroundStyle(canTakeScreenshot ? palette.onAccent : palette.inkTertiary)
                    .frame(width: 38, height: 34)
                    .background(
                        canTakeScreenshot ? palette.accent : theme.insetFill,
                        in: RoundedRectangle(cornerRadius: 10, style: .continuous)
                    )
                    .frame(width: 44, height: 44)
                    .contentShape(Rectangle())
            }
            .buttonStyle(SePressable(scale: 0.94))
            .disabled(!canTakeScreenshot)
            .accessibilityLabel(String(localized: "截图"))
            .accessibilityIdentifier("desktop.toolbar.screenshot")
        case .systemKeys:
            deckSystemMenu
        case .dictation:
            deckIconButton(
                systemImage: "mic", label: String(localized: "听写"), active: dictationVisible,
                disabled: !acceptsInput || hostBlocksInput, id: "desktop.toolbar.dictation"
            ) {
                stripExpanded = false
                dictationVisible = true
            }
        case .trackpad:
            deckIconButton(
                systemImage: "rectangle.and.hand.point.up.left", label: String(localized: "触控板"),
                active: fullscreenPresented ? fullscreenTrackpad : !deckCollapsed && trackpadExpanded,
                disabled: false, id: "desktop.deck.trackpadToggle",
                action: toggleTrackpad
            )
        case .more:
            deckIconButton(
                systemImage: "ellipsis", label: String(localized: "更多"), active: false, disabled: false,
                id: "desktop.toolbar.more"
            ) {
                stripExpanded = false
                moreVisible = true
            }
        }
    }

    private func togglePhoneKeyboard() {
        keyboardSwitcherPresented = false
        if keyboardVisible && keyboardMode == .phone && acceptsInput {
            withAnimation(reduceMotion ? nil : .easeOut(duration: 0.18)) { keyboardVisible = false }
        } else {
            switchKeyboardMode(to: .phone)
        }
    }

    private func toggleTrackpad() {
        stripExpanded = false
        withAnimation(reduceMotion ? nil : .easeOut(duration: 0.2)) {
            if fullscreenPresented {
                fullscreenTrackpad.toggle()
            } else if deckCollapsed {
                deckCollapsed = false
                trackpadExpanded = true
            } else {
                trackpadExpanded.toggle()
            }
        }
    }

    private func deckKeyboardControl(fullscreen: Bool) -> some View {
        let keyboardActive = keyboardVisible && acceptsInput
        let title: String = {
            if keyboardActive, keyboardMode == .phone { return "IME" }
            return keyboardDocked ? (keyboardFunctionLayer ? "Fn" : "ABC") : "ABC"
        }()
        // Always keep a single stable Button identity (never swap Menu/Button
        // across keyboardActive transitions) and present a controlled popover so
        // system IME focus transitions cannot cancel or destroy the trigger.
        return Button {
            if keyboardActive {
                keyboardSwitcherPresented.toggle()
            } else {
                toggleKeyboard()
            }
        } label: {
            HStack(spacing: 4) {
                Text(title)
                    .font(SeNocturneType.font(13, weight: keyboardActive ? .semibold : .medium, mono: true))
                Image(systemName: "chevron.down")
                    .font(.system(size: 9.5, weight: keyboardActive ? .semibold : .medium))
                    .rotationEffect(.degrees(keyboardSwitcherPresented ? 180 : 0))
            }
            .foregroundStyle(
                keyboardActive
                    ? palette.accent
                    : (canEnableControl ? palette.ink : palette.inkTertiary)
            )
            .frame(width: DesktopDeckTool.keyboardWidth - 4, height: 36)
            .background(
                keyboardActive ? palette.accentSubtle : theme.insetFill.opacity(0.65),
                in: RoundedRectangle(cornerRadius: 10, style: .continuous)
            )
            .frame(width: DesktopDeckTool.keyboardWidth, height: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(SePressable(scale: 0.94))
        .disabled(!keyboardActive && !canEnableControl)
        .accessibilityLabel(String(localized: "键盘"))
        .accessibilityIdentifier("desktop.toolbar.keyboard")
        .popover(isPresented: shown($keyboardSwitcherPresented, fullscreen), arrowEdge: .bottom) {
            keyboardSwitcherPopover
                .presentationCompactAdaptation(.popover)
        }
    }

    private var keyboardSwitcherPopover: some View {
        VStack(alignment: .leading, spacing: 2) {
            keyboardSwitcherRow(
                title: String(localized: "电脑键盘"),
                systemImage: (keyboardMode == .computer && !keyboardFunctionLayer) ? "checkmark" : "keyboard",
                selected: keyboardMode == .computer && !keyboardFunctionLayer,
                id: "computer"
            ) {
                keyboardSwitcherPresented = false
                keyboardFunctionLayer = false
                switchKeyboardMode(to: .computer)
            }
            keyboardSwitcherRow(
                title: String(localized: "Fn 功能与方向键"),
                systemImage: (keyboardMode == .computer && keyboardFunctionLayer) ? "checkmark" : "fn",
                selected: keyboardMode == .computer && keyboardFunctionLayer,
                id: "fn"
            ) {
                keyboardSwitcherPresented = false
                keyboardFunctionLayer = true
                switchKeyboardMode(to: .computer)
            }
            keyboardSwitcherRow(
                title: String(localized: "输入法"),
                systemImage: keyboardMode == .phone ? "checkmark" : "character.textbox",
                selected: keyboardMode == .phone,
                id: "phone"
            ) {
                keyboardSwitcherPresented = false
                switchKeyboardMode(to: .phone)
            }
            keyboardSwitcherRow(
                title: String(localized: "Switch Mac input source"),
                systemImage: "globe",
                selected: false,
                id: "inputSource"
            ) {
                keyboardSwitcherPresented = false
                var state = DesktopVirtualKeyboardState()
                for message in DesktopVirtualKeyboardCatalog.synthesizeInput(
                    for: DesktopVirtualKeyboardCatalog.inputSourceSwitch,
                    state: &state
                ) {
                    send(message)
                }
            }
            Divider()
                .overlay(theme.hairline)
                .padding(.vertical, 2)
            keyboardSwitcherRow(
                title: String(localized: "收起键盘"),
                systemImage: "keyboard.chevron.compact.down",
                selected: false,
                id: "hide"
            ) {
                keyboardSwitcherPresented = false
                withAnimation(reduceMotion ? nil : .easeOut(duration: 0.18)) {
                    keyboardVisible = false
                    trackpadExpanded = true
                }
            }
        }
        .padding(.vertical, 6)
        .frame(minWidth: 230)
        .background(palette.card)
        .accessibilityIdentifier("desktop.keyboardSwitcherPopover")
    }

    private func keyboardSwitcherRow(
        title: String,
        systemImage: String,
        selected: Bool,
        id: String,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            HStack(spacing: 10) {
                Image(systemName: systemImage)
                    .font(.system(size: 14, weight: selected ? .semibold : .medium))
                    .foregroundStyle(selected ? palette.accent : palette.inkSecondary)
                    .frame(width: 22)
                Text(title)
                    .font(SeNocturneType.font(14, weight: selected ? .semibold : .regular))
                    .foregroundStyle(selected ? palette.accent : palette.ink)
                Spacer(minLength: 8)
            }
            .padding(.horizontal, 14)
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier("desktop.keyboardSwitcher.\(id)")
    }

    private var deckSystemMenu: some View {
        let ready = acceptsInput && !hostBlocksInput
        return Menu {
            DesktopSystemMenuItems(socket: socket, onInput: send, onSleep: { sleepConfirmVisible = true })
        } label: {
            Image(systemName: "command")
                .font(.system(size: 16, weight: .medium))
                .foregroundStyle(ready ? palette.ink : palette.inkTertiary)
                .frame(width: 44, height: 44)
                .contentShape(Rectangle())
        }
        .disabled(!ready)
        .accessibilityLabel(String(localized: "系统键"))
        .accessibilityIdentifier("desktop.toolbar.systemKeys")
    }

    private func deckIconButton(
        systemImage: String,
        label: String,
        active: Bool,
        disabled: Bool,
        id: String,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            Image(systemName: systemImage)
                .font(.system(size: 17, weight: active ? .semibold : .medium))
                .foregroundStyle(
                    disabled ? palette.inkTertiary.opacity(0.5)
                        : (active ? palette.accent : palette.ink)
                )
                .frame(width: 38, height: 34)
                .background(
                    active ? palette.accentSubtle : Color.clear,
                    in: RoundedRectangle(cornerRadius: 10, style: .continuous)
                )
                .frame(minWidth: 44, minHeight: 44)
                .contentShape(Rectangle())
        }
        .buttonStyle(SePressable(scale: 0.94))
        .disabled(disabled)
        .accessibilityLabel(label)
        .accessibilityAddTraits(active ? [.isButton, .isSelected] : [.isButton])
        .accessibilityIdentifier(id)
    }

    private func retryRemoteControl() {
        Task { await session.retryRemoteControl() }
    }

    private var keyboardDocked: Bool { keyboardVisible && keyboardMode == .computer && acceptsInput }

    private func toggleKeyboard() {
        stripExpanded = false
        withAnimation(reduceMotion ? nil : .easeOut(duration: 0.18)) {
            if keyboardVisible && acceptsInput {
                keyboardVisible = false
                trackpadExpanded = true
            } else {
                requestControl(true)
                if acceptsInput {
                    deckCollapsed = false
                    keyboardModeRaw = DesktopKeyboardMode.computer.rawValue
                    keyboardVisible = true
                    if horizontalSizeClass == .compact {
                        trackpadExpanded = false
                    }
                }
            }
        }
    }

    private func switchKeyboardMode(to mode: DesktopKeyboardMode) {
        guard let next = DesktopKeyboardBridgePolicy.switchMode(to: mode, armControl: {
            requestControl(true)
            return acceptsInput
        }) else { return }
        stripExpanded = false
        withAnimation(reduceMotion ? nil : .easeOut(duration: 0.18)) {
            keyboardModeRaw = next.mode.rawValue
            if next.mode == .computer {
                deckCollapsed = false
                if horizontalSizeClass == .compact {
                    trackpadExpanded = false
                }
            }
            keyboardVisible = next.keyboardVisible
        }
    }

    // MARK: - More sheet

    /// Tools the deck had no room for. Fullscreen lists all of them itself.
    private var foldedTools: [DesktopDeckTool] {
        guard !fullscreenPresented else { return [] }
        let visible = DesktopDeckTool.visible(width: deckWidth, dictation: offersDictation)
        return DesktopDeckTool.allCases.filter { !visible.contains($0) && ($0 != .dictation || offersDictation) }
    }

    private var moreSheet: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(foldedTools) { foldedToolRow($0) }
                    if !fullscreenPresented {
                        moreAction(String(localized: "Full screen", table: "DesktopControl"),
                                   systemImage: "arrow.up.left.and.arrow.down.right", id: "fullscreen") {
                            fullscreenAutomatic = false
                            fullscreenPresented = true
                        }
                        .disabled(!allowsView)
                    }
                    moreAction(String(localized: "同步剪贴板到电脑"), systemImage: "arrow.up.doc",
                               id: "pushClipboard") { Task { await socket.sendPhoneClipboard() } }
                        .disabled(!acceptsInput)
                    moreAction(String(localized: "拉取电脑剪贴板"), systemImage: "arrow.down.doc",
                               id: "pullClipboard") { socket.requestClipboard() }
                        .disabled(!acceptsInput)
                    moreDivider
                    if socket.capabilities?.audio == true {
                        moreToggle(String(localized: "播放 Mac 的系统声音"), id: "desktop.audioToggle", isOn: Binding(
                            get: { audioEnabled || (socket.audioState?.enabled ?? false) },
                            set: { desired in
                                audioEnabled = desired
                                if !desired { Task { await audio.setEpoch(nil) } }
                                _ = socket.sendAudio(enabled: desired)
                            }
                        ))
                    }
                    moreToggle(String(localized: "惯性滚动"), id: "desktop.inertialToggle", isOn: $inertialScrollEnabled)
                    moreToggle(String(localized: "指针放大镜"), id: "desktop.loupeToggle", isOn: Binding(
                        get: { loupeSessionOverride ?? loupeEnabled },
                        set: { loupeSessionOverride = $0; loupeEnabled = $0 }
                    ))
                    if socket.capabilities?.virtualDisplayModes.isEmpty == false {
                        moreDivider
                        DesktopVirtualDisplayControls(
                            socket: socket,
                            viewportSize: activeWindowScreenSize,
                            enabled: acceptsInput && !hostBlocksInput
                        )
                    }
                    moreDivider
                    moreAction(String(localized: "手势帮助"), systemImage: "questionmark.circle", id: "help") {
                        helpVisible = true
                    }
                    moreAction(String(localized: "断开"), systemImage: "xmark.circle", id: "disconnect", role: .destructive) {
                        session.disconnectRemoteControl()
                        leave()
                    }
                }
                .padding(.horizontal, 20)
                .padding(.bottom, 24)
            }
            .background(theme.sheetSurface)
            .navigationTitle(Text("更多"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button { moreVisible = false } label: {
                        Text("完成").frame(minWidth: 44, minHeight: 44)
                    }
                    .accessibilityIdentifier("desktop.more.done")
                }
            }
        }
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(.visible)
    }

    private var moreDivider: some View {
        Divider().overlay(theme.hairline).padding(.vertical, 6)
    }

    private var activeWindowScreenSize: CGSize {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        let active = scenes.first { $0.activationState == .foregroundActive } ?? scenes.first
        return active?.screen.bounds.size ?? CGSize(width: 390, height: 844)
    }

    @ViewBuilder private func foldedToolRow(_ tool: DesktopDeckTool) -> some View {
        switch tool {
        case .globe:
            moreAction(String(localized: "输入法"), systemImage: "globe", id: "globe") { switchKeyboardMode(to: .phone) }
                .disabled(!canEnableControl)
        case .systemKeys:
            Menu {
                DesktopSystemMenuItems(
                    socket: socket, onInput: send,
                    onSleep: { closeMore { sleepConfirmVisible = true } }
                )
            } label: { moreLabel(String(localized: "系统键"), systemImage: "command") }
                .disabled(!acceptsInput || hostBlocksInput)
                .accessibilityIdentifier("desktop.more.systemKeys")
        case .dictation:
            moreAction(String(localized: "听写"), systemImage: "mic", id: "dictation") { dictationVisible = true }
                .disabled(!acceptsInput || hostBlocksInput)
        case .trackpad:
            moreAction(String(localized: "触控板"), systemImage: "rectangle.and.hand.point.up.left", id: "trackpad",
                       action: toggleTrackpad)
        case .paste, .upload, .screenshot, .more:
            EmptyView()
        }
    }

    private func moreToggle(_ title: String, id: String, isOn: Binding<Bool>) -> some View {
        Toggle(isOn: isOn) { Text(title).font(SeNocturneType.font(13)).foregroundStyle(palette.ink) }
            .toggleStyle(.switch)
            .frame(minHeight: SeSpace.hitTarget)
            .accessibilityIdentifier(id)
    }

    private func moreAction(_ title: String, systemImage: String, id: String,
                            role: ButtonRole? = nil, action: @escaping () -> Void) -> some View {
        Button(role: role, action: { closeMore(then: action) }) {
            moreLabel(title, systemImage: systemImage, color: role == .destructive ? palette.danger : palette.ink)
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier("desktop.more.\(id)")
    }

    private func closeMore(then action: @escaping () -> Void) {
        afterMore = action
        moreVisible = false
    }

    private func moreLabel(_ title: String, systemImage: String, color: Color? = nil) -> some View {
        HStack {
            Image(systemName: systemImage).font(.system(size: 15, weight: .medium)).frame(width: 24)
            Text(title).font(SeNocturneType.font(13))
            Spacer()
        }
        .foregroundStyle(color ?? palette.ink)
        .frame(minHeight: SeSpace.hitTarget)
        .contentShape(Rectangle())
    }

    // MARK: - Dictation sheet

    private var dictationSheet: some View {
        NavigationStack {
            VStack(spacing: 18) {
                switch dictation.phase {
                case .idle, .requestingPermission, .listening:
                    DesktopDictationListeningView(controller: dictation, enabled: acceptsInput && !hostBlocksInput)
                case .reviewing:
                    ScrollView {
                        Text(dictation.transcript)
                            .font(SeNocturneType.font(15))
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(14)
                            .background(theme.insetFill, in: RoundedRectangle(cornerRadius: SeNocturneRadius.control))
                    }
                    Button {
                        Task { await dictation.start() }
                    } label: {
                        Label("重新听写", systemImage: "arrow.counterclockwise")
                            .frame(minHeight: SeSpace.hitTarget)
                    }
                    .buttonStyle(.bordered)
                    Button {
                        _ = dictation.send { socket.sendDictation($0) }
                        dictationVisible = false
                    } label: {
                        Text("发送到 Mac")
                            .font(SeNocturneType.font(15, weight: .semibold))
                            .frame(maxWidth: .infinity, minHeight: 48)
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(!acceptsInput || hostBlocksInput)
                    .accessibilityIdentifier("desktop.dictation.send")
                case let .denied(microphone, _):
                    ContentUnavailableView {
                        Label("无法使用听写", systemImage: "mic.slash")
                    } description: {
                        Text(!microphone
                             ? String(localized: "需要在系统设置中允许麦克风。")
                             : String(localized: "需要在系统设置中允许语音识别。"))
                    }
                case let .unavailable(message):
                    ContentUnavailableView {
                        Label("无法使用听写", systemImage: "waveform.slash")
                    } description: {
                        Text(message)
                    }
                }
                Spacer(minLength: 0)
            }
            .padding(20)
            .background(theme.sheetSurface)
            .navigationTitle(Text("听写"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("取消") {
                        dictation.cancel()
                        dictationVisible = false
                    }
                    .frame(minWidth: 44, minHeight: 44)
                    .accessibilityIdentifier("desktop.dictation.cancel")
                }
            }
        }
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(.visible)
        .task {
            if dictation.phase == .idle { await dictation.start() }
        }
        .onDisappear { dictation.cancel() }
    }

    private var helpSheet: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    Text("Desktop gestures").font(SeNocturneType.font(24, weight: .semibold)).accessibilityAddTraits(.isHeader)
                    Text("Trackpad: drag anywhere to move the cursor. Direct touch: tap the target on screen.")
                    Text("Tap: left click. Double tap: double click. Two-finger tap or long press: right click.")
                    Text("Two fingers on the trackpad scroll. Three fingers left/right switch Spaces, three fingers up opens Mission Control.")
                    Text("Control must be allowed on the host and for this device. The toolbar only starts or stops this session’s control; it never changes host permissions.")
                    Text("Screenshots open a target picker: send to a terminal window, an agent session, the Mac clipboard or the system share sheet. Nothing is sent until you choose.")
                }
                .font(SeNocturneType.font(15))
                .foregroundStyle(palette.ink)
                .padding(24)
            }
            .background(theme.sheetSurface)
            .navigationTitle(Text("Desktop gesture help"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { helpVisible = false }.frame(minWidth: 44, minHeight: 44)
                }
            }
        }
    }

    // MARK: - Fullscreen

    private func exitFullscreen() {
        releaseDragLock()
        fullscreenPresented = false
        // Explicit exit in this landscape orientation parks auto-fullscreen.
        fullscreenOptOut = fullscreenLandscape
        _ = fullscreenAutomation.evaluate(isLandscape: fullscreenLandscape, isFullscreen: false, userExitedFullscreen: fullscreenOptOut)
    }

    private func fullscreenRotated(landscape: Bool) {
        let returned = fullscreenLandscape && !landscape
        fullscreenLandscape = landscape
        if returned, fullscreenAutomatic, !showsDialog { exitFullscreen() }
    }

    private func releaseDragLock() {
        guard trackpadLocked else { return }
        socket.send(.button(button: "left", down: false))
        trackpadLocked = false
    }

    private func evaluateFullscreenAutomation(isLandscape landscape: Bool) {
        // A cover cannot come up over an open dialog; closing it checks again.
        guard isVisible, isSelected, allowsView, socket.state != .revoked, !showsDialog else { return }
        if fullscreenAutomation.evaluate(isLandscape: landscape, isFullscreen: fullscreenPresented,
                                         userExitedFullscreen: fullscreenOptOut) {
            fullscreenAutomatic = true
            fullscreenPresented = true
        }
        if !landscape { fullscreenOptOut = false }
    }

    // MARK: - Input

    /// 120 ms monitor-edge push: switch displays without dropping control.
    private func autoSwitchDisplay(_ display: String, _ landing: CGPoint) {
        guard display != socket.selectedDisplay else { return }
        trackpadLocked = false
        pointer.set(landing, for: display)
        socket.selectDisplay(display)
    }

    private func send(_ message: DesktopInputMessage) {
        guard acceptsInput else { return }
        socket.send(message)
    }

    /// Opening the page means controlling, unless Settings says to watch.
    private func startControlOnEntry() {
        guard armsControl, canEnableControl else { return }
        armsControl = false
        if startInControl, !acceptsInput { requestControl(true) }
    }

    private func requestControl(_ requested: Bool) {
        if !requested { armsControl = false }
        guard let accepted = controlSwitchModel.acceptedRequest(requested) else { return }
        if accepted {
            _ = socket.applyUserControlRequest(true, canEnableControl: canEnableControl)
        } else {
            relinquishControl()
        }
    }

    private func relinquishControl() {
        keyboardSwitcherPresented = false
        keyboardVisible = false
        trackpadLocked = false
        _ = socket.applyUserControlRequest(false, canEnableControl: canEnableControl)
    }

    private func suspendControlForTransientInterruption(reason: String) {
        keyboardSwitcherPresented = false
        trackpadLocked = false
        _ = socket.suspendControlForTransientInterruption(reason: reason)
    }

    private func controlPersistenceContext() -> DesktopControlPersistencePolicy.Context {
        DesktopControlPersistencePolicy.Context(
            canEnableControl: canEnableControl,
            controlActive: socket.controlActive,
            deviceAllowsControl: allowsView && allowsControl,
            hostControlEnabled: socket.controlEnabled,
            accessibilityGranted: socket.info?.permissions.accessibility ?? false,
            connectionState: socket.state,
            hostBlocksFrames: hostBlocksInput,
            issue: socket.issue
        )
    }

    private func reconcileControl(reason: String) {
        let action = socket.reconcileControlPersistence(controlPersistenceContext(), reason: reason)
        switch action {
        case .relinquishControl:
            keyboardSwitcherPresented = false
            keyboardVisible = false
            trackpadLocked = false
        case .suspendControl:
            keyboardSwitcherPresented = false
            trackpadLocked = false
        case .activateControl, .none:
            break
        }
    }

    private func updateIdleTimer() {
        let keepAwake = isSelected && (isVisible || fullscreenPresented) && scenePhase == .active
        UIApplication.shared.isIdleTimerDisabled = keepAwake ? true : previousIdleTimerDisabled
    }

    // MARK: - Screenshot → C3's target picker

    @MainActor private func takeScreenshot() async {
        guard canTakeScreenshot, let display = socket.selectedDisplay, !screenshotBusy else { return }
        screenshotBusy = true
        screenshotError = nil
        defer { screenshotBusy = false }
        do {
            let data = try await session.http.desktopScreenshot(display: display, format: "png", quality: 80)
            guard isVisible || fullscreenPresented, allowsView, scenePhase == .active, socket.state != .revoked else { return }
            guard let image = UIImage(data: data) else {
                screenshotError = String(localized: "Could not share the screenshot. Check host screen recording permission and connection, then try again.")
                return
            }
            // Freeze the latest frame and hand it to C3's flow; the picker owns
            // every target decision (terminal / agent / clipboard / share).
            shotFlowImage = image
        } catch {
            screenshotError = String(localized: "Could not share the screenshot. Check host screen recording permission and connection, then try again.")
        }
    }

}

// MARK: - Isolated high-frequency subviews (prevent 25–60Hz frame/telemetry rebuilds of inputDeck)

/// Top status chrome observing live telemetry (`desktopFPS`, `desktopBitrateKbps`,
/// `rttMs`, `pathStats`, `latestStats`, `frameSize`) and its own 250ms freshness clock.
private struct DesktopSessionChromeView: View {
    let session: WorkspaceSession
    let hostTitle: String
    let qualityPreset: DesktopQualityPreset
    let liveQualityPreset: DesktopLiveQualityPreset
    let controlSwitchModel: DesktopControlSwitch.Model
    let updatesFreshness: Bool
    let onBack: () -> Void
    let onRequestControl: (Bool) -> Void
    let onRetry: () -> Void

    @Environment(\.sePalette) private var palette
    @State private var statsPopoverVisible = false
    @State private var freshnessWallTimeMs = UInt64(Date().timeIntervalSince1970 * 1000)

    private var socket: DesktopSocket { session.desktopSocket }
    private var streaming: Bool { socket.state == .streaming }

    var body: some View {
        let pathLabel = DesktopSessionCaption.pathLabel(for: socket.pathStats, nowMs: freshnessWallTimeMs)
        let rttMs = DesktopSessionCaption.rttMs(pathSample: socket.pathStats, transportRttMs: session.telemetry.rttMs)
        let fps = session.telemetry.desktopFPS
        let kbps = session.telemetry.desktopBitrateKbps
        let summaryParts: [String] = {
            var items: [String] = []
            if !streaming, let link = DesktopSessionCaption.link(route: session.telemetry.activeRouteKind, carrier: socket.carrier) {
                return [link]
            }
            if let pathLabel { items.append(pathLabel) }
            if streaming { items.append("\(fps)fps") }
            if let rttMs { items.append("\(rttMs)ms") }
            if streaming && kbps > 0 { items.append("\(kbps)k") }
            if items.isEmpty { items.append(qualityPreset.title) }
            return items
        }()
        HStack(spacing: 6) {
            Button(action: onBack) {
                Image(systemName: "chevron.backward")
                    .font(.system(size: 17, weight: .semibold))
                    .foregroundStyle(palette.ink)
                    .frame(width: 44, height: 44)
                    .contentShape(Rectangle())
            }
            .buttonStyle(SePressable(scale: 0.94))
            .accessibilityLabel(String(localized: "My Macs"))
            .accessibilityIdentifier("desktop.backToMacs")
            .frame(width: 44)
            Button {
                statsPopoverVisible.toggle()
            } label: {
                VStack(spacing: 1) {
                    Text(hostTitle)
                        .font(SeNocturneType.font(14, weight: .semibold))
                        .foregroundStyle(palette.ink)
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .accessibilityAddTraits(.isHeader)
                    HStack(spacing: 4) {
                        Circle()
                            .fill(streaming ? palette.live : palette.inkTertiary)
                            .frame(width: 5, height: 5)
                            .accessibilityHidden(true)
                        Text(summaryParts.joined(separator: " · "))
                            .font(SeNocturneType.font(10, mono: true))
                            .monospacedDigit()
                            .foregroundStyle(palette.inkTertiary)
                            .lineLimit(1)
                            .truncationMode(.tail)
                            .accessibilityIdentifier("desktop.caption")
                    }
                }
                .frame(maxWidth: .infinity, minHeight: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(String(localized: "Desktop stream telemetry"))
            .accessibilityIdentifier("desktop.statsButton")
            .popover(isPresented: $statsPopoverVisible, arrowEdge: .top) {
                desktopStatsPopover(pathLabel: pathLabel, rttMs: rttMs)
                    .presentationCompactAdaptation(.popover)
            }
            DesktopDisplayMenu(socket: socket)
            DesktopControlSwitchView(model: controlSwitchModel, onRequest: onRequestControl, onRetry: onRetry)
        }
        .padding(.horizontal, 6)
        .frame(height: 48)
        .background(Color.black)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("desktop.chrome")
        .task(id: updatesFreshness) {
            guard updatesFreshness else { return }
            while !Task.isCancelled {
                freshnessWallTimeMs = UInt64(Date().timeIntervalSince1970 * 1000)
                do { try await Task.sleep(for: .milliseconds(250)) }
                catch { return }
            }
        }
    }

    private func desktopStatsPopover(pathLabel: String?, rttMs: Int?) -> some View {
        let stats = socket.latestStats
        let codecName = socket.activeCodec.displayName
        let resolution = socket.frameSize.width > 0 && socket.frameSize.height > 0
            ? "\(Int(socket.frameSize.width))×\(Int(socket.frameSize.height))"
            : "—"
        let bitrateText = session.telemetry.desktopBitrateKbps > 0
            ? "\(session.telemetry.desktopBitrateKbps) kbps (\(ConnectionTelemetry.formatByteRate(session.telemetry.desktopBytesPerSec)))"
            : "0 kbps"
        return VStack(alignment: .leading, spacing: 8) {
            desktopStatRow(String(localized: "链路"), [pathLabel, socket.carrier.title].compactMap { $0 }.joined(separator: " · "))
            desktopStatRow(String(localized: "编码"), socket.activeCodec.displayName)
            let targetWidth = socket.info?.streamFeatures?.contains("clarityV1") == true
                ? liveQualityPreset.maxWidth : qualityPreset.maxWidth
            let targetBitrate = socket.info?.streamFeatures?.contains("clarityV1") == true
                ? liveQualityPreset.bitrateKbps : qualityPreset.bitrateKbps
            let targetFPS = socket.info?.streamFeatures?.contains("clarityV1") == true
                ? liveQualityPreset.target(
                    highFrameRateSupported: UIScreen.main.maximumFramesPerSecond >= 120,
                    requestedFPS: liveQualityPreset == .original120 ? 120 : 60).fps
                : qualityPreset.fps
            desktopStatRow(String(localized: "目标"), "\(targetWidth)w · \(targetBitrate)k · \(targetFPS)fps")
            if let negotiated = socket.qualityConfirmation {
                desktopStatRow(String(localized: "协商"), "\(negotiated.maxWidth)w · \(negotiated.bitrateKbps)k · \(negotiated.fps)fps")
            }
            desktopStatRow(String(localized: "实测帧尺寸"), resolution)
            desktopStatRow(String(localized: "实测帧率"), "\(session.telemetry.desktopFPS) fps")
            desktopStatRow(String(localized: "实测吞吐"), bitrateText)
            desktopStatRow(String(localized: "延迟"), rttMs.map { "\($0) ms · 抖动 \(Int(stats.jitterMs.rounded())) ms" } ?? "—")
            if let queueMs = stats.queueMs {
                desktopStatRow(String(localized: "队列延迟"), "\(queueMs) ms")
            }
            desktopStatRow(String(localized: "丢帧"), "\(stats.lostFrames)")
            desktopStatRow(String(localized: "画质"), qualityPreset.title)
        }
        .padding(14)
        .frame(minWidth: 230)
        .background(palette.card)
        .accessibilityIdentifier("desktop.statsPopover")
    }

    private func desktopStatRow(_ label: String, _ value: String) -> some View {
        HStack(spacing: 12) {
            Text(label)
                .font(SeNocturneType.font(11))
                .foregroundStyle(palette.inkSecondary)
            Spacer(minLength: 8)
            Text(verbatim: value)
                .font(SeNocturneType.font(11, weight: .medium, mono: true))
                .monospacedDigit()
                .foregroundStyle(palette.ink)
        }
    }
}

/// High-frequency video/cursor stage isolated from `DesktopFeatureView` so 25–60Hz
/// decoded frames, cursor datagrams, and cursor freshness ticks never invalidate `inputDeck`.
private struct DesktopCanvasStageView: View {
    let session: WorkspaceSession
    let allowsView: Bool
    let acceptsInput: Bool
    let contentMode: DesktopCanvasContentMode
    /// Space at the edges covered by other controls.
    let overlayInsets: EdgeInsets
    let dragLocked: Bool
    let inertialScrollEnabled: Bool
    let loupeEnabled: Bool
    let screenshotError: String?
    let updatesFreshness: Bool
    let pointer: DesktopPointerController
    let onInput: (DesktopInputMessage) -> Void
    let onKeyboard: () -> Void
    let onLoupeToggle: () -> Void
    let onAutoSwitchDisplay: (String, CGPoint) -> Void
    let onRetry: () -> Void

    @Environment(\.sePalette) private var palette
    @Environment(\.seThemeMode) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var canvasZoom: CGFloat = 1
    @State private var requestedZoom: CGFloat? = nil
    @State private var cursorFreshnessUptime = ProcessInfo.processInfo.systemUptime

    private var socket: DesktopSocket { session.desktopSocket }

    var body: some View {
        let sample = socket.freshCursor(at: cursorFreshnessUptime)
        ZStack {
            Color.black
            DesktopFeedSurface(
                frame: socket.frame,
                displayID: socket.selectedDisplay,
                cursorHidden: socket.cursorHidden,
                separateCursor: socket.capabilities?.separateCursor == true,
                cursorSample: sample,
                cursorSampledAt: sample?.acceptedAt,
                loupeEnabled: loupeEnabled,
                displays: socket.displays,
                mode: .trackpad,
                acceptsInput: acceptsInput,
                contentMode: contentMode,
                dragLocked: dragLocked,
                inertialScrolling: inertialScrollEnabled,
                zoom: requestedZoom,
                pointer: pointer,
                onInput: onInput,
                onKeyboard: onKeyboard,
                onLoupeToggle: onLoupeToggle,
                onZoomChanged: { zoom in
                    canvasZoom = zoom
                    requestedZoom = nil
                },
                onAutoSwitchDisplay: onAutoSwitchDisplay,
                onNeedsKeyframe: { if socket.isVisible { socket.requestKeyframe() } },
                detailProvider: { display, region in
                    guard socket.info?.streamFeatures?.contains("clarityV1") == true,
                          allowsView, socket.isVisible, socket.state == .streaming,
                          socket.hostState?.blocksFrames != true,
                          socket.selectedDisplay == display else { throw CancellationError() }
                    let data = try await session.http.desktopDetail(display: display, region: region)
                    guard allowsView, socket.isVisible, socket.state == .streaming,
                          socket.hostState?.blocksFrames != true,
                          socket.selectedDisplay == display else { throw CancellationError() }
                    return data
                }
            )
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .clipped()
        .overlay {
            if socket.frame == nil { emptyState }
            if socket.state == .reconnecting { reconnectingBadge }
            if let state = socket.hostState, state.blocksFrames {
                DesktopHostStateView(state: state, session: session, socket: socket)
            }
        }
        .overlay(alignment: .topLeading) {
            DesktopModifierStatus(state: Bindable(socket).keyboard).padding(overlayInsets)
        }
        .overlay(alignment: .topTrailing) {
            if canvasZoom > 1.001 {
                HStack(spacing: 0) {
                    if acceptsInput { DesktopRecoverButton(pointer: pointer) }
                    Button {
                        requestedZoom = 1
                        canvasZoom = 1
                    } label: {
                        HStack(spacing: 4) {
                            Text(String(format: "%.1f×", canvasZoom))
                                .font(SeNocturneType.font(11, weight: .semibold, mono: true))
                            Image(systemName: "arrow.counterclockwise")
                                .font(.system(size: 10, weight: .semibold))
                        }
                        .foregroundStyle(palette.ink)
                        .padding(.horizontal, 10)
                        .padding(.vertical, 6)
                        .background(theme.sheetSurface.opacity(0.9), in: Capsule())
                        .overlay(Capsule().strokeBorder(palette.stroke, lineWidth: 1))
                        .frame(minWidth: 44, minHeight: 44)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .padding(.trailing, 8)
                    .accessibilityLabel(String(localized: "重置画面缩放"))
                    .accessibilityIdentifier("desktop.canvas.resetZoom")
                    .transition(.opacity)
                }
                .padding(overlayInsets)
            }
        }
        .overlay(alignment: .bottom) {
            VStack(spacing: 6) {
                DesktopUploadStatus(queue: session.desktopUploads)
                if let notice = socket.clipboardNotice {
                    Label(notice, systemImage: "doc.on.doc")
                        .font(SeNocturneType.font(11, mono: true))
                        .padding(.horizontal, 10).padding(.vertical, 6)
                        .background(theme.sheetSurface.opacity(0.94), in: Capsule())
                        .overlay(Capsule().strokeBorder(theme.insetStroke, lineWidth: 1))
                        .transition(.opacity)
                        .allowsHitTesting(false)
                }
                if let message = guidanceMessage {
                    guidance(text: message)
                        .padding(.horizontal, 12)
                }
            }
            .padding(overlayInsets)
        }
        .animation(reduceMotion ? nil : SeNocturneMotion.quick, value: socket.clipboardNotice)
        .task(id: updatesFreshness) {
            guard updatesFreshness else { return }
            while !Task.isCancelled {
                cursorFreshnessUptime = ProcessInfo.processInfo.systemUptime
                do { try await Task.sleep(for: .milliseconds(250)) }
                catch { return }
            }
        }
    }

    private var reconnectingBadge: some View {
        VStack {
            VStack(spacing: 3) {
                Label("Reconnecting… Last frame", systemImage: "arrow.clockwise")
                if let connectionDetail {
                    Text(verbatim: connectionDetail).foregroundStyle(palette.inkSecondary)
                }
            }
                .font(SeNocturneType.font(12))
                .padding(10)
                .background(theme.sheetSurface.opacity(0.95), in: Capsule())
                .padding(12)
            Spacer()
        }
        .padding(overlayInsets)
        .allowsHitTesting(false)
    }

    private var emptyState: some View {
        VStack(spacing: 12) {
            if socket.state == .connecting || socket.state == .reconnecting { ProgressView() }
            else { Image(systemName: "display").font(.system(size: 34)).accessibilityHidden(true) }
            Text(statusTitle).font(SeNocturneType.font(18, weight: .semibold))
            Text(verbatim: connectionDetail ?? String(localized: "Your desktop appears here when the host starts sharing."))
                .accessibilityIdentifier("desktop.connection")
                .font(SeNocturneType.font(13))
                .foregroundStyle(palette.inkSecondary)
                .multilineTextAlignment(.center)
        }
        .padding(28)
        .allowsHitTesting(false)
    }

    private var connectionDetail: String? {
        guard socket.state == .connecting || socket.state == .reconnecting else { return nil }
        let link = DesktopSessionCaption.link(route: session.telemetry.activeRouteKind, carrier: socket.carrier)
        let parts = [link, DesktopSessionCaption.step(socket.phase)].compactMap { $0 }
        return parts.isEmpty ? nil : parts.joined(separator: "\n")
    }

    private var statusTitle: String {
        guard allowsView else { return String(localized: "Screen viewing not permitted") }
        switch socket.state {
        case .idle:
            if let issue = socket.issue {
                switch issue {
                case .screenPermission: return String(localized: "Screen Recording required")
                case .inputPermission: return String(localized: "Accessibility required")
                case .disabled: return String(localized: "Remote desktop disabled")
                case .unsupported: return String(localized: "Remote desktop unsupported")
                case .viewForbidden: return String(localized: "Screen viewing not permitted")
                default: return String(localized: "Desktop disconnected")
                }
            }
            return String(localized: "Desktop disconnected")
        case .connecting: return String(localized: "Connecting to desktop…")
        case .streaming: return acceptsInput ? String(localized: "Controlling") : String(localized: "Viewing desktop")
        case .reconnecting: return String(localized: "Reconnecting… Last frame")
        case .paused: return String(localized: "Desktop paused")
        case .revoked: return String(localized: "Desktop access revoked")
        }
    }

    private var guidanceMessage: String? {
        if !allowsView { return String(localized: "Ask the host owner to grant this device screen viewing permission.") }
        if socket.state == .revoked { return String(localized: "Access was revoked. Pair this device again from the host.") }
        if let screenshotError { return screenshotError }
        if let issue = socket.issue { return issue.message }
        if let info = socket.info {
            if !info.supported { return String(localized: "This host does not support remote desktop.") }
            if !info.viewEnabled { return String(localized: "Enable remote desktop viewing in the host’s settings.") }
            if !info.permissions.screenRecording { return String(localized: "On the Mac, allow Screen Recording in System Settings → Privacy & Security, then retry.") }
        }
        return nil
    }

    private func guidance(text: String) -> some View {
        HStack(alignment: .top, spacing: 8) {
            Image(systemName: "info.circle").accessibilityHidden(true)
            Text(text).font(SeNocturneType.font(12)).fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 0)
            if allowsView && socket.state != .connecting && socket.state != .revoked &&
                (socket.state != .streaming || socket.info?.permissions.accessibility == false) {
                Button("Retry", action: onRetry)
                    .frame(minWidth: 44, minHeight: 44)
                    .accessibilityLabel(Text("Reconnect remote desktop"))
            }
        }
        .foregroundStyle(palette.inkSecondary)
        .padding(.horizontal, 14).padding(.vertical, 8)
        .background(theme.insetFill, in: RoundedRectangle(cornerRadius: SeNocturneRadius.control))
        .accessibilityIdentifier("desktop.guidance")
    }
}

private extension DesktopSocket {
    func freshCursor(at uptime: TimeInterval) -> DesktopCursorTracker.Sample? {
        if let datagram = cursorDatagram, uptime - datagram.acceptedAt <= DesktopCursorTracker.staleAfter {
            return datagram
        }
        guard let reliable = cursorState, reliable.visible,
              let acceptedAt = cursorStateUpdatedAt,
              uptime - acceptedAt <= DesktopCursorTracker.staleAfter else { return nil }
        return DesktopCursorTracker.Sample(
            epoch: UInt32(truncatingIfNeeded: reliable.epoch), seq: UInt32(truncatingIfNeeded: reliable.seq),
            u: reliable.u, v: reliable.v, visible: reliable.visible,
            shape: DesktopCursorShapeName.shape(fromWire: reliable.shape), acceptedAt: acceptedAt
        )
    }
}

private struct DesktopRecoverButton: View {
    let pointer: DesktopPointerController
    @Environment(\.seThemeMode) private var theme
    @Environment(\.sePalette) private var palette

    var body: some View {
        Button { pointer.canvas?.recoverPointer() } label: {
            Image(systemName: "cursorarrow.rays")
                .foregroundStyle(palette.ink)
                .frame(width: 44, height: 44)
                .background(theme.sheetSurface.opacity(0.9), in: Circle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text(String(localized: "Find pointer", table: "DesktopControl")))
        .accessibilityIdentifier("desktop.canvas.recoverPointer")
    }
}
