import Carbon
import AppKit

enum HotKeyActionID: UInt32 {
    case toggleClipboard = 1 // ⌘⇧V
    case captureSelection = 2 // ⌥⌘4
}

final class HotKeyManager: @unchecked Sendable {
    static let shared = HotKeyManager()

    private var hotKeys: [UInt32: EventHotKeyRef] = [:]
    private var eventHandler: EventHandlerRef?
    var onTrigger: (@MainActor (UInt32) -> Void)?

    init() {}

    func registerDefaultShortcuts() {
        registerClipboardShortcut()
        if UserDefaults.standard.bool(forKey: "enableCaptureHotKey") {
            registerCaptureShortcut()
        }
    }

    func registerClipboardShortcut() {
        // Key Code 9 is 'v', ⌘⇧V (cmdKey + shiftKey)
        register(id: HotKeyActionID.toggleClipboard.rawValue, keyCode: 9, modifiers: UInt32(cmdKey | shiftKey))
    }

    func registerCaptureShortcut() {
        // Key Code 21 is '4', ⌥⌘4 (cmdKey + optionKey)
        register(id: HotKeyActionID.captureSelection.rawValue, keyCode: 21, modifiers: UInt32(cmdKey | optionKey))
    }

    func unregisterCaptureShortcut() {
        unregister(id: HotKeyActionID.captureSelection.rawValue)
    }

    func register(id: UInt32, keyCode: UInt32, modifiers: UInt32) {
        setupEventHandlerIfNeeded()

        if let existing = hotKeys[id] {
            UnregisterEventHotKey(existing)
            hotKeys.removeValue(forKey: id)
        }

        var hotKeyID = EventHotKeyID()
        hotKeyID.signature = OSType(0x4E584252) // "NXBR"
        hotKeyID.id = id

        var hotKeyRef: EventHotKeyRef?
        let err = RegisterEventHotKey(keyCode, modifiers, hotKeyID, GetEventDispatcherTarget(), 0, &hotKeyRef)
        if err == noErr, let ref = hotKeyRef {
            hotKeys[id] = ref
        }
    }

    func unregister(id: UInt32) {
        if let ref = hotKeys[id] {
            UnregisterEventHotKey(ref)
            hotKeys.removeValue(forKey: id)
        }
    }

    func unregisterAll() {
        for (_, ref) in hotKeys {
            UnregisterEventHotKey(ref)
        }
        hotKeys.removeAll()

        if let eventHandler = eventHandler {
            RemoveEventHandler(eventHandler)
            self.eventHandler = nil
        }
    }

    private func setupEventHandlerIfNeeded() {
        guard eventHandler == nil else { return }

        var eventType = EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed))

        let handlerProc: EventHandlerUPP = { _, event, userData in
            guard let userData = userData, let event = event else { return noErr }
            let manager = Unmanaged<HotKeyManager>.fromOpaque(userData).takeUnretainedValue()

            var hotKeyID = EventHotKeyID()
            let status = GetEventParameter(
                event,
                EventParamName(kEventParamDirectObject),
                EventParamType(typeEventHotKeyID),
                nil,
                MemoryLayout<EventHotKeyID>.size,
                nil,
                &hotKeyID
            )

            if status == noErr {
                let id = hotKeyID.id
                Task { @MainActor in
                    manager.onTrigger?(id)
                }
            }
            return noErr
        }

        let selfPtr = Unmanaged.passUnretained(self).toOpaque()
        InstallEventHandler(GetEventDispatcherTarget(), handlerProc, 1, &eventType, selfPtr, &eventHandler)
    }

    deinit {
        unregisterAll()
    }
}
