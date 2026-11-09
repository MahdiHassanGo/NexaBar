import Foundation
import AppKit

final class ScreenshotWatcher: @unchecked Sendable {
    private var sources: [DispatchSourceFileSystemObject] = []
    private var fileDescriptors: [Int32] = []
    private var processedFiles: [String: Date] = [:]
    private let queue = DispatchQueue(label: "com.nexabar.screenshotwatcher", qos: .utility)
    private var isRunning = false
    private var startTime: Date = Date()
    private var isScanning = false

    var onScreenshotDetected: ((URL) -> Void)?

    init() {
        // Register default preference if not already set
        UserDefaults.standard.register(defaults: [
            "autoSyncScreenshots": true,
            "enableCaptureHotKey": true
        ])
    }

    func start() {
        queue.async { [weak self] in
            guard let self = self, !self.isRunning else { return }
            self.isRunning = true
            self.startTime = Date().addingTimeInterval(-2) // small buffer for very recent shots
            self.prepopulateExistingFiles()
            self.setupWatchers()
        }
    }

    func stop() {
        queue.async { [weak self] in
            guard let self = self else { return }
            self.isRunning = false
            for source in self.sources {
                source.cancel()
            }
            self.sources.removeAll()
            for fd in self.fileDescriptors {
                close(fd)
            }
            self.fileDescriptors.removeAll()
        }
    }

    /// Periodic fallback poll called from AppState's clipboardTimer
    func poll() {
        queue.async { [weak self] in
            guard let self = self, self.isRunning else { return }
            self.scanDirectories()
        }
    }

    /// Determine active directories where macOS saves screenshots
    static func targetDirectories() -> [URL] {
        var result: [URL] = []

        // 1. Check custom com.apple.screencapture location
        if let customLocation = CFPreferencesCopyAppValue("location" as CFString, "com.apple.screencapture" as CFString) as? String,
           !customLocation.isEmpty {
            let expanded = NSString(string: customLocation).expandingTildeInPath
            var isDir: ObjCBool = false
            if FileManager.default.fileExists(atPath: expanded, isDirectory: &isDir), isDir.boolValue {
                result.append(URL(fileURLWithPath: expanded, isDirectory: true))
            }
        }

        // 2. Add standard Desktop directory
        if let desktop = FileManager.default.urls(for: .desktopDirectory, in: .userDomainMask).first {
            if !result.contains(where: { $0.path == desktop.path }) {
                result.append(desktop)
            }
        }

        return result
    }

    private func setupWatchers() {
        let directories = Self.targetDirectories()

        for dir in directories {
            let fd = open(dir.path, O_EVTONLY)
            guard fd >= 0 else { continue }
            fileDescriptors.append(fd)

            let source = DispatchSource.makeFileSystemObjectSource(
                fileDescriptor: fd,
                eventMask: [.write, .extend, .attrib],
                queue: queue
            )

            source.setEventHandler { [weak self] in
                self?.scanDirectories()
            }

            source.setCancelHandler {
                close(fd)
            }

            sources.append(source)
            source.resume()
        }
    }

    private func prepopulateExistingFiles() {
        let directories = Self.targetDirectories()
        for dir in directories {
            guard let fileURLs = try? FileManager.default.contentsOfDirectory(
                at: dir,
                includingPropertiesForKeys: [.contentModificationDateKey],
                options: .skipsHiddenFiles
            ) else { continue }

            for url in fileURLs where isScreenshot(url: url) {
                if let modDate = (try? url.resourceValues(forKeys: [.contentModificationDateKey]))?.contentModificationDate {
                    processedFiles[url.path] = modDate
                }
            }
        }
    }

    private func scanDirectories() {
        guard !isScanning else { return }
        isScanning = true
        defer { isScanning = false }

        let directories = Self.targetDirectories()
        for dir in directories {
            guard let fileURLs = try? FileManager.default.contentsOfDirectory(
                at: dir,
                includingPropertiesForKeys: [.contentModificationDateKey, .fileSizeKey],
                options: .skipsHiddenFiles
            ) else { continue }

            for url in fileURLs {
                processCandidate(url: url)
            }
        }
    }

    private func processCandidate(url: URL, attempt: Int = 1) {
        guard isScreenshot(url: url) else { return }

        guard let values = try? url.resourceValues(forKeys: [.contentModificationDateKey, .fileSizeKey]),
              let modDate = values.contentModificationDate,
              let size = values.fileSize else {
            return
        }

        // Must be modified after this watcher started
        if modDate < startTime {
            return
        }

        // Already processed this exact modification
        if let previousMod = processedFiles[url.path], previousMod >= modDate {
            return
        }

        // If file is 0 bytes or still being written by macOS, retry after 150ms
        if size == 0 {
            if attempt <= 5 {
                queue.asyncAfter(deadline: .now() + 0.15) { [weak self] in
                    self?.processCandidate(url: url, attempt: attempt + 1)
                }
            }
            return
        }

        // Ensure file can be opened and decoded as an image
        guard let image = NSImage(contentsOf: url), image.isValid, image.size.width > 0, image.size.height > 0 else {
            if attempt <= 5 {
                queue.asyncAfter(deadline: .now() + 0.15) { [weak self] in
                    self?.processCandidate(url: url, attempt: attempt + 1)
                }
            }
            return
        }

        // Mark as processed
        processedFiles[url.path] = modDate

        // Notify callback
        let detectedURL = url
        DispatchQueue.main.async { [weak self] in
            self?.onScreenshotDetected?(detectedURL)
        }
    }

    private func isScreenshot(url: URL) -> Bool {
        let name = url.lastPathComponent
        if name.hasPrefix(".") { return false }

        let ext = url.pathExtension.lowercased()
        guard ["png", "jpg", "jpeg", "heic", "tiff"].contains(ext) else { return false }

        // Common filename prefixes across macOS languages
        let prefixMatches = name.hasPrefix("Screenshot") ||
                            name.hasPrefix("Screen Shot") ||
                            name.hasPrefix("Capture") ||
                            name.hasPrefix("Bildschirmfoto") ||
                            name.hasPrefix("Captura de pantalla") ||
                            name.hasPrefix("Schermopname")

        if prefixMatches {
            return true
        }

        // Check macOS screenshot extended attribute
        let path = url.path
        let xattrLen = getxattr(path, "com.apple.metadata:kMDItemIsScreenCapture", nil, 0, 0, 0)
        if xattrLen > 0 {
            return true
        }

        return false
    }
}

