import SwiftUI
import AppKit

struct WhatsNewView: View {
    let version: String
    let bodyText: String
    var onDismiss: (() -> Void)?
    @AppStorage("nexaAppearance") private var appearance = "system"

    var body: some View {
        VStack(spacing: 16) {
            header
            patchNotesCard
            footer
        }
        .padding(22)
        .frame(width: 440, height: 490)
        .background(NexaBackground())
        .tint(NexaTheme.accent)
        .preferredColorScheme(NexaTheme.colorScheme(for: appearance))
    }

    private var header: some View {
        HStack(spacing: 12) {
            ZStack {
                RoundedRectangle(cornerRadius: 14, style: .continuous)
                    .fill(NexaTheme.accent.opacity(0.12))
                    .frame(width: 44, height: 44)
                Image(systemName: "sparkles")
                    .font(.system(size: 22))
                    .foregroundStyle(NexaTheme.accent)
            }

            VStack(alignment: .leading, spacing: 3) {
                Text("What’s New in NexaBar")
                    .font(.system(size: 16, weight: .semibold, design: .rounded))
                Text("v\(version) • Updated automatically")
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(.secondary)
            }

            Spacer()

            if let onDismiss {
                Button {
                    onDismiss()
                } label: {
                    Image(systemName: "xmark.circle.fill")
                        .font(.title3)
                        .foregroundStyle(.secondary)
                }
                .buttonStyle(.plain)
                .help("Close")
            }
        }
    }

    private var patchNotesCard: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Label("Patch Notes", systemImage: "doc.text")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(.secondary)
                Spacer()
            }

            ScrollView {
                VStack(alignment: .leading, spacing: 10) {
                    Text(LocalizedStringKey(cleanBodyText))
                        .font(.system(size: 12))
                        .lineSpacing(3)
                        .foregroundStyle(.primary)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .textSelection(.enabled)
                }
                .padding(14)
            }
            .background(Color.primary.opacity(0.035), in: RoundedRectangle(cornerRadius: 12, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 12, style: .continuous)
                    .strokeBorder(Color.primary.opacity(0.08), lineWidth: 0.8)
            )
        }
    }

    private var cleanBodyText: String {
        let trimmed = bodyText.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty {
            return "This update includes performance improvements and stability bug fixes."
        }
        return trimmed
    }

    private var footer: some View {
        HStack(spacing: 10) {
            Button("View on GitHub") {
                let tag = version.hasPrefix("v") ? version : "v\(version)"
                if let url = URL(string: "https://github.com/MahdiHassanGo/NexaBar/releases/tag/\(tag)") {
                    NSWorkspace.shared.open(url)
                }
            }
            .buttonStyle(NexaButtonStyle())

            Spacer()

            Button("Got it!") {
                onDismiss?()
            }
            .buttonStyle(NexaButtonStyle(prominent: true))
        }
    }
}

@MainActor
final class WhatsNewWindowController: NSObject, NSWindowDelegate {
    static let shared = WhatsNewWindowController()
    private var window: NSWindow?

    func show(version: String, body: String) {
        if let existing = window, existing.isVisible {
            existing.makeKeyAndOrderFront(nil)
            NSApp.activate(ignoringOtherApps: true)
            return
        }

        let contentView = WhatsNewView(
            version: version,
            bodyText: body,
            onDismiss: { [weak self] in
                self?.close()
            }
        )

        let hosting = NSHostingController(rootView: contentView)
        let win = NSWindow(contentViewController: hosting)
        win.title = "NexaBar Update — What’s New"
        win.styleMask = [.titled, .closable, .fullSizeContentView]
        win.titlebarAppearsTransparent = true
        win.titleVisibility = .hidden
        win.isMovableByWindowBackground = true
        win.delegate = self
        win.center()
        win.isReleasedWhenClosed = false
        win.backgroundColor = .clear
        win.hasShadow = true

        self.window = win
        win.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    func close() {
        window?.close()
        window = nil
    }

    func windowWillClose(_ notification: Notification) {
        window = nil
    }
}
