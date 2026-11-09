import Foundation
import Combine
import AppKit
import ServiceManagement
import CoreAudio

@MainActor
final class AppState: ObservableObject {
    @Published var cpuPercent: Double = 0
    @Published var memoryPercent: Double = 0
    @Published var memoryUsedGB: Double = 0
    @Published var memoryTotalGB: Double = 0
    @Published var diskPercent: Double = 0
    @Published var diskUsedGB: Double = 0
    @Published var diskTotalGB: Double = 0
    @Published var cpuTemperature: Double?
    @Published var downloadBytesPerSecond: Double = 0
    @Published var uploadBytesPerSecond: Double = 0
    @Published var audioDevices: [AudioDeviceItem] = []
    @Published var appAudioItems: [AppAudioItem] = []
    @Published var clipboardItems: [ClipboardItem] = []
    @Published var toastMessage: String?
    @Published var statusVersion: Int = 0
    @Published var launchAtLogin: Bool = false

    var onRequestClosePopover: (() -> Void)?
    var onRequestTogglePopover: (() -> Void)?
    var onRequestCloseClipboard: (() -> Void)?
    var onRequestToggleClipboard: (() -> Void)?

    let clipboard = ClipboardManager()
    var updateManager = UpdateManager.shared
    private let monitor = SystemMonitor()
    private let audio = AudioController()
    private let appAudio = AppAudioController()
    private let screenshot = ScreenshotController()
    private let screenshotWatcher = ScreenshotWatcher()
    private let hotkey = HotKeyManager.shared
    private let worker = DispatchQueue(label: "com.nexabar.monitor", qos: .utility)
    private var monitorTimer: Timer?
    private var clipboardTimer: Timer?
    private var volumeTimer: Timer?
    private var toastTask: Task<Void, Never>?
    private var audioPropertyListenerBlock: AudioObjectPropertyListenerBlock?

    var currentMenuBarMode: String {
        let mode = UserDefaults.standard.string(forKey: "menuBarMode") ?? "compact"
        if mode == "compact" { return "compact" }
        return "balanced"
    }

    var menuBarSummaryText: String {
        let mode = currentMenuBarMode
        let cpu = Int(cpuPercent.rounded())
        let mem = Int(memoryPercent.rounded())
        let disk = Int(diskPercent.rounded())
        let down = ByteFormatter.rate(downloadBytesPerSecond)

        let cpuStr = String(format: "%2d%%", cpu)
        let memStr = String(format: "%2d%%", mem)
        let diskStr = String(format: "%2d%%", disk)

        if mode == "compact" {
            return "CPU \(cpuStr) RAM \(memStr)"
        } else {
            return "CPU \(cpuStr) RAM \(memStr) SSD \(diskStr) NET \(down)"
        }
    }

    var menuBarText: String {
        menuBarSummaryText
    }

    var menuBarToolTip: String {
        let cpu = Int(cpuPercent.rounded())
        let mem = Int(memoryPercent.rounded())
        let disk = Int(diskPercent.rounded())
        let tempStr = cpuTemperature.map { "\(Int($0.rounded()))°C" } ?? "N/A"
        let down = ByteFormatter.rate(downloadBytesPerSecond)
        let up = ByteFormatter.rate(uploadBytesPerSecond)
        return "NexaBar (⌘⇧V for Clipboard)\nCPU: \(cpu)% (\(tempStr)) | RAM: \(mem)% | SSD: \(disk)%\nNetwork: ↓\(down) ↑\(up)"
    }

    private func symbolAttachment(named systemName: String, accessibilityLabel: String) -> NSAttributedString {
        let config = NSImage.SymbolConfiguration(pointSize: 13.0, weight: .semibold)
        guard let img = NSImage(systemSymbolName: systemName, accessibilityDescription: accessibilityLabel)?.withSymbolConfiguration(config) else {
            return NSAttributedString(string: " ")
        }
        img.isTemplate = true
        let attachment = NSTextAttachment()
        attachment.image = img
        attachment.bounds = CGRect(x: 0, y: -2.2, width: 14.5, height: 13.5)
        return NSAttributedString(attachment: attachment)
    }

    var menuBarAttributedString: NSAttributedString {
        let mode = currentMenuBarMode
        let cpu = Int(cpuPercent.rounded())
        let mem = Int(memoryPercent.rounded())
        let disk = Int(diskPercent.rounded())
        let down = ByteFormatter.rate(downloadBytesPerSecond)

        let font = NSFont.monospacedDigitSystemFont(ofSize: 12.0, weight: .medium)
        let paragraphStyle = NSMutableParagraphStyle()
        paragraphStyle.lineBreakMode = .byClipping

        let attrs: [NSAttributedString.Key: Any] = [
            .font: font,
            .foregroundColor: NSColor.labelColor,
            .paragraphStyle: paragraphStyle
        ]

        let cpuStr = String(format: " %2d%%", cpu)
        let memStr = String(format: " %2d%%", mem)
        let diskStr = String(format: " %2d%%", disk)
        let netStr = " \(down)"

        let result = NSMutableAttributedString()

        if mode == "compact" {
            // Compact: CPU and RAM with individual icons
            result.append(symbolAttachment(named: "cpu", accessibilityLabel: "CPU"))
            result.append(NSAttributedString(string: "\(cpuStr)  ", attributes: attrs))

            result.append(symbolAttachment(named: "memorychip", accessibilityLabel: "RAM"))
            result.append(NSAttributedString(string: memStr, attributes: attrs))
        } else {
            // Balanced: CPU, RAM, Storage, and Internet each with their own icon
            result.append(symbolAttachment(named: "cpu", accessibilityLabel: "CPU"))
            result.append(NSAttributedString(string: "\(cpuStr)  ", attributes: attrs))

            result.append(symbolAttachment(named: "memorychip", accessibilityLabel: "RAM"))
            result.append(NSAttributedString(string: "\(memStr)  ", attributes: attrs))

            result.append(symbolAttachment(named: "internaldrive", accessibilityLabel: "Storage"))
            result.append(NSAttributedString(string: "\(diskStr)  ", attributes: attrs))

            result.append(symbolAttachment(named: "network", accessibilityLabel: "Internet"))
            result.append(NSAttributedString(string: netStr, attributes: attrs))
        }

        return result
    }

    func start() {
        clipboardItems = clipboard.items
        refreshMonitor()
        refreshAudio()
        refreshLaunchAtLogin()
        setupAudioListeners()

        // Register Global Hotkeys:
        // ⌘⇧V -> Opens Clipboard History directly
        // ⌥⌘4 -> Captures selection directly to clipboard (if enabled)
        hotkey.onTrigger = { [weak self] actionId in
            if actionId == HotKeyActionID.toggleClipboard.rawValue {
                self?.onRequestToggleClipboard?()
            } else if actionId == HotKeyActionID.captureSelection.rawValue {
                self?.captureSelection()
            }
        }
        hotkey.registerDefaultShortcuts()

        // Start watching macOS screenshot directories (e.g. ⌘⇧4)
        screenshotWatcher.onScreenshotDetected = { [weak self] fileURL in
            Task { @MainActor [weak self] in
                guard let self = self else { return }
                let autoSync = UserDefaults.standard.object(forKey: "autoSyncScreenshots") as? Bool ?? true
                guard autoSync else { return }

                if let _ = self.clipboard.importImage(from: fileURL, isScreenshot: true, copyToPasteboard: true) {
                    self.clipboardItems = self.clipboard.items
                    self.showToast("Screenshot copied to clipboard")
                }
            }
        }
        screenshotWatcher.start()

        monitorTimer = Timer.scheduledTimer(withTimeInterval: 2.0, repeats: true) { [weak self] _ in
            Task { @MainActor [weak self] in self?.refreshMonitor() }
        }
        monitorTimer?.tolerance = 0.5

        clipboardTimer = Timer.scheduledTimer(withTimeInterval: 1.0, repeats: true) { [weak self] _ in
            Task { @MainActor [weak self] in self?.refreshClipboard() }
        }
        clipboardTimer?.tolerance = 0.3

        volumeTimer = Timer.scheduledTimer(withTimeInterval: 10.0, repeats: true) { [weak self] _ in
            Task { @MainActor [weak self] in self?.refreshAudio() }
        }
        volumeTimer?.tolerance = 2.0

        updateManager.start()
    }

    func stop() {
        monitorTimer?.invalidate()
        clipboardTimer?.invalidate()
        volumeTimer?.invalidate()
        monitorTimer = nil
        clipboardTimer = nil
        volumeTimer = nil
        removeAudioListeners()
        screenshotWatcher.stop()
        hotkey.unregisterAll()
        appAudio.stop()
        updateManager.stop()
    }

    private func setupAudioListeners() {
        let block: AudioObjectPropertyListenerBlock = { [weak self] _, _ in
            Task { @MainActor [weak self] in
                self?.refreshAudio()
            }
        }
        self.audioPropertyListenerBlock = block

        var devAddress = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyDevices,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        var defAddress = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyDefaultOutputDevice,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        var procAddress = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyProcessObjectList,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )

        let systemObj = AudioObjectID(kAudioObjectSystemObject)
        let queue = DispatchQueue.global(qos: .utility)
        AudioObjectAddPropertyListenerBlock(systemObj, &devAddress, queue, block)
        AudioObjectAddPropertyListenerBlock(systemObj, &defAddress, queue, block)
        AudioObjectAddPropertyListenerBlock(systemObj, &procAddress, queue, block)
    }

    private func removeAudioListeners() {
        guard let block = audioPropertyListenerBlock else { return }
        var devAddress = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyDevices,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        var defAddress = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyDefaultOutputDevice,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        var procAddress = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyProcessObjectList,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )

        let systemObj = AudioObjectID(kAudioObjectSystemObject)
        let queue = DispatchQueue.global(qos: .utility)
        AudioObjectRemovePropertyListenerBlock(systemObj, &devAddress, queue, block)
        AudioObjectRemovePropertyListenerBlock(systemObj, &defAddress, queue, block)
        AudioObjectRemovePropertyListenerBlock(systemObj, &procAddress, queue, block)
        audioPropertyListenerBlock = nil
    }


    func refreshMonitor() {
        let monitor = self.monitor
        worker.async { [weak self, monitor] in
            let snapshot = monitor.snapshot()
            Task { @MainActor [weak self] in
                self?.cpuPercent = snapshot.cpuPercent
                self?.memoryPercent = snapshot.memoryPercent
                self?.memoryUsedGB = snapshot.memoryUsedGB
                self?.memoryTotalGB = snapshot.memoryTotalGB
                self?.diskPercent = snapshot.diskPercent
                self?.diskUsedGB = snapshot.diskUsedGB
                self?.diskTotalGB = snapshot.diskTotalGB
                self?.cpuTemperature = snapshot.cpuTemperature
                self?.downloadBytesPerSecond = snapshot.downloadBytesPerSecond
                self?.uploadBytesPerSecond = snapshot.uploadBytesPerSecond
                self?.statusVersion &+= 1
            }
        }
    }

    func refreshClipboard(force: Bool = false) {
        screenshotWatcher.poll()
        if clipboard.poll(force: force) {
            clipboardItems = clipboard.items
        }
    }

    func setCaptureHotKey(enabled: Bool) {
        UserDefaults.standard.set(enabled, forKey: "enableCaptureHotKey")
        if enabled {
            hotkey.registerCaptureShortcut()
            showToast("Capture shortcut (⌥⌘4) enabled")
        } else {
            hotkey.unregisterCaptureShortcut()
            showToast("Capture shortcut disabled")
        }
    }

    func copyClipboardItem(_ item: ClipboardItem) {
        clipboard.copy(item)
        showToast(item.type == .image ? "Image Copied" : "Copied")
    }

    func deleteClipboardItem(_ item: ClipboardItem) {
        clipboard.delete(item)
        clipboardItems = clipboard.items
    }

    func clearClipboardHistory() {
        clipboard.clear()
        clipboardItems = []
        showToast("Clipboard history cleared")
    }

    func refreshAudio() {
        let audio = self.audio
        let appAudio = self.appAudio
        let currentAppItems = self.appAudioItems
        Task.detached(priority: .utility) { [weak self] in
            let devices = audio.getOutputDevices()
            let apps = appAudio.getRunningAudioApps(existingItems: currentAppItems)
            appAudio.synchronize(apps: apps)
            Task { @MainActor [weak self] in
                self?.audioDevices = devices
                self?.appAudioItems = apps
            }
        }
    }

    func setDeviceVolume(device: AudioDeviceItem, volume: Double) {
        if let index = audioDevices.firstIndex(where: { $0.id == device.id }) {
            audioDevices[index].volume = volume
        }
        let audio = self.audio
        Task.detached(priority: .userInitiated) {
            audio.setDeviceVolume(deviceID: device.id, volume: volume)
        }
    }

    func toggleDeviceMute(device: AudioDeviceItem) {
        if let index = audioDevices.firstIndex(where: { $0.id == device.id }) {
            audioDevices[index].isMuted.toggle()
        }
        let audio = self.audio
        Task.detached(priority: .userInitiated) {
            audio.toggleDeviceMute(deviceID: device.id, currentMute: !device.isMuted)
        }
    }

    func setDefaultAudioOutput(device: AudioDeviceItem) {
        for i in 0..<audioDevices.count {
            audioDevices[i].isDefaultOutput = (audioDevices[i].id == device.id)
        }
        let audio = self.audio
        Task.detached(priority: .userInitiated) { [weak self] in
            audio.setDefaultOutputDevice(id: device.id)
            let updated = audio.getOutputDevices()
            Task { @MainActor [weak self] in
                self?.audioDevices = updated
                self?.showToast("Audio output: \(device.name)")
            }
        }
    }

    func setAppVolume(app: AppAudioItem, volume: Double) {
        guard let index = appAudioItems.firstIndex(where: { $0.id == app.id }) else { return }
        appAudioItems[index].volume = volume
        let updatedApp = appAudioItems[index]

        appAudio.setAppVolume(app: updatedApp, volume: volume) { [weak self] errorMessage in
            guard let errorMessage else { return }
            Task { @MainActor [weak self] in
                self?.showToast(errorMessage)
            }
        }
    }

    func toggleAppMute(app: AppAudioItem) {
        guard let index = appAudioItems.firstIndex(where: { $0.id == app.id }) else { return }
        appAudioItems[index].isMuted.toggle()
        let updatedApp = appAudioItems[index]

        appAudio.setAppMute(app: updatedApp, isMuted: updatedApp.isMuted) { [weak self] errorMessage in
            guard let errorMessage else { return }
            Task { @MainActor [weak self] in
                self?.showToast(errorMessage)
            }
        }
    }

    func captureSelection() {
        onRequestClosePopover?()
        showToast("Select an area to capture")

        let screenshot = self.screenshot
        Task.detached(priority: .userInitiated) { [weak self] in
            try? await Task.sleep(for: .milliseconds(250))
            let success = screenshot.captureSelectionToClipboard()
            try? await Task.sleep(for: .milliseconds(150))
            Task { @MainActor [weak self] in
                self?.refreshClipboard(force: true)
                self?.showToast(success ? "Screenshot copied to clipboard" : "Capture cancelled")
            }
        }
    }

    func showToast(_ message: String) {
        toastTask?.cancel()
        toastMessage = message
        toastTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(1.8))
            guard !Task.isCancelled else { return }
            self?.toastMessage = nil
        }
    }

    func refreshLaunchAtLogin() {
        if #available(macOS 13.0, *) {
            launchAtLogin = (SMAppService.mainApp.status == .enabled)
        }
    }

    func toggleLaunchAtLogin(enabled: Bool) {
        if #available(macOS 13.0, *) {
            do {
                if enabled {
                    if SMAppService.mainApp.status != .enabled {
                        try SMAppService.mainApp.register()
                    }
                    showToast("Launch at login enabled")
                } else {
                    if SMAppService.mainApp.status == .enabled {
                        try SMAppService.mainApp.unregister()
                    }
                    showToast("Launch at login disabled")
                }
                refreshLaunchAtLogin()
            } catch {
                showToast(enabled ? "Install NexaBar to Applications to enable Launch at Login" : "Failed to change Launch at Login")
                refreshLaunchAtLogin()
            }
        }
    }
}
