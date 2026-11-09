import AppKit
import Foundation

enum ClipboardType: String, Codable {
    case text
    case image
}

struct ClipboardItem: Identifiable, Codable, Equatable {
    let id: UUID
    let type: ClipboardType
    let text: String?
    let imageFileName: String?
    let width: Int?
    let height: Int?
    let fileSize: String?
    let isScreenshot: Bool?
    let createdAt: Date

    init(text: String, createdAt: Date = Date()) {
        self.id = UUID()
        self.type = .text
        self.text = text
        self.imageFileName = nil
        self.width = nil
        self.height = nil
        self.fileSize = nil
        self.isScreenshot = nil
        self.createdAt = createdAt
    }

    init(imageFileName: String, width: Int, height: Int, fileSize: String, isScreenshot: Bool = false, createdAt: Date = Date()) {
        self.id = UUID()
        self.type = .image
        self.text = nil
        self.imageFileName = imageFileName
        self.width = width
        self.height = height
        self.fileSize = fileSize
        self.isScreenshot = isScreenshot
        self.createdAt = createdAt
    }
}

final class ClipboardManager: @unchecked Sendable {
    private let pasteboard = NSPasteboard.general
    private var lastChangeCount: Int
    private(set) var items: [ClipboardItem] = []
    private let storageKey = "clipboardHistory"
    private let maximumItems = 50
    private let retentionHours: Double = 24.0 // Keep history for at most 24 hours
    private var lastPurgeDate: Date = Date.distantPast

    let imagesDirectory: URL

    init() {
        let home = FileManager.default.homeDirectoryForCurrentUser
        imagesDirectory = home.appendingPathComponent(".nexabar/clipboard_images", isDirectory: true)
        try? FileManager.default.createDirectory(at: imagesDirectory, withIntermediateDirectories: true)

        lastChangeCount = pasteboard.changeCount
        load()
        purgeExpiredItems(force: true)
    }

    @discardableResult
    func poll(force: Bool = false) -> Bool {
        let didChange = purgeExpiredItems(force: force)

        let changeCount = pasteboard.changeCount
        guard force || changeCount != lastChangeCount else { return didChange }
        lastChangeCount = changeCount

        // 1. Try reading Image from Pasteboard (direct NSImage or file URL)
        if let objects = pasteboard.readObjects(forClasses: [NSImage.self, NSURL.self], options: nil) {
            for obj in objects {
                let imageToUse: NSImage?
                if let img = obj as? NSImage {
                    imageToUse = img
                } else if let url = obj as? URL, ["png", "jpg", "jpeg", "tiff", "heic", "webp"].contains(url.pathExtension.lowercased()) {
                    imageToUse = NSImage(contentsOf: url)
                } else {
                    imageToUse = nil
                }

                if let image = imageToUse,
                   let tiffData = image.tiffRepresentation,
                   let bitmap = NSBitmapImageRep(data: tiffData),
                   let pngData = bitmap.representation(using: .png, properties: [:]) {

                    let width = Int(bitmap.pixelsWide)
                    let height = Int(bitmap.pixelsHigh)

                    let sizeFormatted = ByteFormatter.bytes(Int64(pngData.count))
                    let fileName = "\(UUID().uuidString).png"
                    let fileURL = imagesDirectory.appendingPathComponent(fileName)

                    do {
                        try pngData.write(to: fileURL)
                        let newItem = ClipboardItem(
                            imageFileName: fileName,
                            width: width,
                            height: height,
                            fileSize: sizeFormatted
                        )
                        items.insert(newItem, at: 0)
                        trimAndSave()
                        return true
                    } catch {
                        // Ignore error saving image
                    }
                }
            }
        }

        // 2. Try reading Text from Pasteboard
        if let text = pasteboard.string(forType: .string)?.trimmingCharacters(in: .whitespacesAndNewlines),
           !text.isEmpty {
            if items.first?.text == text { return didChange }
            items.removeAll { $0.text == text }
            items.insert(ClipboardItem(text: text), at: 0)
            trimAndSave()
            return true
        }

        return didChange
    }

    /// Import an image file (e.g. from macOS screenshot capture) into NexaBar clipboard history
    /// and optionally copy it directly to NSPasteboard.general
    @discardableResult
    func importImage(from url: URL, isScreenshot: Bool = true, copyToPasteboard: Bool = true) -> ClipboardItem? {
        guard let image = NSImage(contentsOf: url),
              let tiffData = image.tiffRepresentation,
              let bitmap = NSBitmapImageRep(data: tiffData),
              let pngData = bitmap.representation(using: .png, properties: [:]) else {
            return nil
        }

        let width = Int(bitmap.pixelsWide)
        let height = Int(bitmap.pixelsHigh)
        let sizeFormatted = ByteFormatter.bytes(Int64(pngData.count))

        // Check if top item is already this identical image (e.g. within 2.5 seconds)
        if let first = items.first, first.type == .image,
           first.width == width, first.height == height,
           abs(first.createdAt.timeIntervalSinceNow) < 2.5 {
            if copyToPasteboard {
                pasteboard.clearContents()
                pasteboard.writeObjects([image])
                lastChangeCount = pasteboard.changeCount
            }
            return first
        }

        let fileName = "\(UUID().uuidString).png"
        let fileURL = imagesDirectory.appendingPathComponent(fileName)

        do {
            try pngData.write(to: fileURL)
            let newItem = ClipboardItem(
                imageFileName: fileName,
                width: width,
                height: height,
                fileSize: sizeFormatted,
                isScreenshot: isScreenshot
            )
            items.insert(newItem, at: 0)
            trimAndSave()

            if copyToPasteboard {
                pasteboard.clearContents()
                pasteboard.writeObjects([image])
                lastChangeCount = pasteboard.changeCount
            }

            return newItem
        } catch {
            return nil
        }
    }

    func copy(_ item: ClipboardItem) {
        pasteboard.clearContents()
        if item.type == .image, let fileName = item.imageFileName {
            let fileURL = imagesDirectory.appendingPathComponent(fileName)
            if let image = NSImage(contentsOf: fileURL) {
                pasteboard.writeObjects([image])
            }
        } else if let text = item.text {
            pasteboard.setString(text, forType: .string)
        }
        lastChangeCount = pasteboard.changeCount
    }

    func delete(_ item: ClipboardItem) {
        if item.type == .image, let fileName = item.imageFileName {
            let fileURL = imagesDirectory.appendingPathComponent(fileName)
            try? FileManager.default.removeItem(at: fileURL)
        }
        items.removeAll { $0.id == item.id }
        save()
    }

    func clear() {
        for item in items {
            if item.type == .image, let fileName = item.imageFileName {
                let fileURL = imagesDirectory.appendingPathComponent(fileName)
                try? FileManager.default.removeItem(at: fileURL)
            }
        }
        items.removeAll()
        save()
    }

    func getImageURL(for item: ClipboardItem) -> URL? {
        guard item.type == .image, let fileName = item.imageFileName else { return nil }
        return imagesDirectory.appendingPathComponent(fileName)
    }

    @discardableResult
    func purgeExpiredItems(force: Bool = false) -> Bool {
        let now = Date()
        guard force || now.timeIntervalSince(lastPurgeDate) >= 30.0 else { return false }
        lastPurgeDate = now

        let cutoff = now.addingTimeInterval(-retentionHours * 3600)
        let expired = items.filter { $0.createdAt < cutoff }
        let hasExpired = !expired.isEmpty

        if hasExpired {
            for item in expired {
                if item.type == .image, let fileName = item.imageFileName {
                    let fileURL = imagesDirectory.appendingPathComponent(fileName)
                    try? FileManager.default.removeItem(at: fileURL)
                }
            }
            items.removeAll { $0.createdAt < cutoff }
            save()
        }

        // Periodically purge any orphaned screenshot/clipboard image files on disk older than 24 hours
        if let fileURLs = try? FileManager.default.contentsOfDirectory(at: imagesDirectory, includingPropertiesForKeys: [.contentModificationDateKey], options: .skipsHiddenFiles) {
            let activeImageNames = Set(items.compactMap { $0.imageFileName })
            for url in fileURLs {
                if !activeImageNames.contains(url.lastPathComponent) {
                    let modDate = (try? url.resourceValues(forKeys: [.contentModificationDateKey]))?.contentModificationDate ?? Date.distantPast
                    if modDate < cutoff {
                        try? FileManager.default.removeItem(at: url)
                    }
                }
            }
        }

        return hasExpired
    }

    private func trimAndSave() {
        if items.count > maximumItems {
            let overflow = items.suffix(from: maximumItems)
            for item in overflow {
                if item.type == .image, let fileName = item.imageFileName {
                    let fileURL = imagesDirectory.appendingPathComponent(fileName)
                    try? FileManager.default.removeItem(at: fileURL)
                }
            }
            items = Array(items.prefix(maximumItems))
        }
        save()
    }

    private func load() {
        guard let data = UserDefaults.standard.data(forKey: storageKey),
              let decoded = try? JSONDecoder().decode([ClipboardItem].self, from: data) else {
            return
        }
        items = Array(decoded.prefix(maximumItems))
    }

    private func save() {
        guard let data = try? JSONEncoder().encode(items) else { return }
        UserDefaults.standard.set(data, forKey: storageKey)
    }
}
