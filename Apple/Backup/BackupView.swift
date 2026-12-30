import CryptoKit
import SwiftUI

struct BackupPreview: Decodable {
    let token, created: UInt64
    let sources, pending, removed, channels, programmes, favorites, groups: Int
    let compact: Bool
}

enum BackupFile {
    static func write(_ document: String, to url: URL) throws {
        let body = Data(document.utf8)
        try (Data(SHA256.hash(data: body)) + body).write(to: url, options: .atomic)
    }

    static func read(_ url: URL) throws -> String {
        let limit = 16 * 1024 * 1024 + SHA256.byteCount
        guard let size = try url.resourceValues(forKeys: [.fileSizeKey]).fileSize, size <= limit
        else { throw IPTVError.core("backupLimit") }
        let data = try Data(contentsOf: url)
        let body = data.dropFirst(SHA256.byteCount)
        guard data.count == size, data.prefix(SHA256.byteCount).elementsEqual(SHA256.hash(data: body)),
              let text = String(data: body, encoding: .utf8) else { throw IPTVError.core("invalidBackup") }
        return text
    }
}

extension LibraryModel {
    fileprivate var canRestore: Bool {
        selection == nil && refreshing.isEmpty && !importing && !importingGuide
    }

    func inspectBackup(_ document: String) throws -> BackupPreview? {
        var missing: [Int] = []
        for source in sources where source.kind != nil && !source.needsCredentials {
            if let subscription = try request(["kind": "subscription", "slot": source.slot]).subscription,
               try SourceKeychain.missing(subscription.credential_ref) {
                missing.append(source.slot)
            }
        }
        return try request(["kind": "previewBackup", "document": document, "missing": missing]).backup_preview
    }

    func restore(_ preview: BackupPreview) throws {
        guard canRestore else { throw IPTVError.core("backupBusy") }
        let reply = try request(["kind": "restoreBackup", "token": preview.token])
        apply(reply)
        for slot in reply.cleared_slots ?? [] { GuideLinks.clear(slot: slot) }
        retiredCredentials.formUnion(reply.retired_sources ?? [])
        clearRetiredCredentials()
        rulePreview = nil
        programmePreview = nil
        programmeLibrary = nil
        followedProgrammes = nil
        programmeCorrection = nil
        programmePacks = []
        guidePage = nil
        guideBinding = nil
        sourceErrors.removeAll()
        notice = nil
        programmeNotice = nil
        guideNotice = nil
    }
}

struct BackupView: View {
    let model: LibraryModel
    let close: () -> Void
    @AppStorage("compactChannels") private var compact = true
    @State private var file: URL?
    @State private var saved = false
    @State private var replacing = false
    @State private var preview: BackupPreview?
    @State private var notice: LocalizedStringKey?
    private enum BackupWork { case create, inspect }
    @State private var work: BackupWork?
    @FocusState private var previewFocused: Bool
    @FocusState private var createFocused: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 20) {
            TVPanelHeader(title: "Backup and Restore", systemImage: "externaldrive.badge.timemachine")
            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    if let preview {
                        details(preview)
                    } else if replacing {
                        TVNoticeBanner(message: "Replace the backup on this device?", systemImage: "exclamationmark.triangle")
                        AdaptiveActions {
                            Button("Cancel") { replacing = false }
                                .buttonStyle(TVPillButtonStyle())
                            Button("Replace Backup", role: .destructive) { replacing = false; create() }
                                .buttonStyle(TVPillButtonStyle(isDestructive: true))
                        }
                    } else {
                        TVNoticeBanner(message: "Stored on this device only. Includes subscription settings, rules and preferences. Excludes URLs, passwords and guide data.")
                        if !saved {
                            Text("No backup yet")
                                .font(AppTheme.Typography.rowTitle)
                                .foregroundStyle(AppTheme.secondaryText)
                        }
                        if let notice { TVNoticeBanner(message: notice) }
                        VStack(spacing: AppTheme.Layout.rowSpacing) {
                            Button {
                                if saved { replacing = true; notice = nil } else { create() }
                            } label: {
                                TVMenuRowLabel(title: work == .create ? "Working" : "Create Backup",
                                               systemImage: "square.and.arrow.down")
                            }
                            .buttonStyle(TVMenuRowButtonStyle())
                            .focused($createFocused)
                            .disabled(work != nil || file == nil)

                            if saved {
                                Button { inspect() } label: {
                                    TVMenuRowLabel(title: work == .inspect ? "Working" : "Preview Restore",
                                                   systemImage: "arrow.counterclockwise.circle", disclosure: work != .inspect)
                                }
                                .buttonStyle(TVMenuRowButtonStyle())
                                .focused($previewFocused)
                                .disabled(work != nil)
                            }

                            Button(action: close) {
                                TVMenuRowLabel(title: "Back", systemImage: "arrow.uturn.backward")
                            }
                            .buttonStyle(TVMenuRowButtonStyle())
                        }
                    }
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 12)
            }
            .scrollIndicators(.hidden)
        }
        .padding(28)
        .tvDetailContainer()
        .onAppear {
            guard let path = model.databasePath else { notice = "Can’t read or save the backup"; return }
            var url = URL(fileURLWithPath: path).deletingLastPathComponent().appending(path: "configuration.iptvbackup")
            #if DEBUG && targetEnvironment(simulator)
            if ProcessInfo.processInfo.environment["IPTV_REMOTE_FIXTURE"] != nil {
                let id = ProcessInfo.processInfo.environment["IPTV_BACKUP_TEST"].flatMap(UUID.init(uuidString:)) ?? UUID()
                url = FileManager.default.temporaryDirectory.appending(path: id.uuidString)
            }
            #endif
            file = url
            saved = FileManager.default.fileExists(atPath: url.path)
        }
        .task {
            await Task.yield()
            guard !Task.isCancelled else { return }
            if saved { previewFocused = true } else { createFocused = true }
        }
        .onExitCommand {
            if preview != nil { cancel() }
            else if replacing { replacing = false }
            else { close() }
        }
        .onDisappear { file = nil; cancel() }
    }

    private func metric(_ title: LocalizedStringKey, _ value: Int) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Text(title)
                .font(AppTheme.Typography.rowTitle)
                .foregroundStyle(AppTheme.secondaryText)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 0)
            Text(value, format: .number)
                .font(AppTheme.Typography.rowTitleEmphasized)
                .foregroundStyle(AppTheme.primaryText)
                .monospacedDigit()
                .fixedSize()
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 12)
        .frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
        .background(AppTheme.subtleFill, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
    }

    @ViewBuilder private func details(_ p: BackupPreview) -> some View {
        Text(Date(timeIntervalSince1970: TimeInterval(p.created)), format: .dateTime.year().month().day().hour().minute())
            .font(AppTheme.Typography.rowDetail)
            .foregroundStyle(AppTheme.secondaryText)
        Grid(alignment: .topLeading, horizontalSpacing: 16, verticalSpacing: 12) {
            GridRow { metric("Subscriptions", p.sources); metric("Details Needed", p.pending) }
            GridRow { metric("Channel Rules (2)", p.channels); metric("Programme Rules (2)", p.programmes) }
            GridRow { metric("My Groups", p.groups); metric("To Remove", p.removed) }
        }
        TVNoticeBanner(message: "Restoring replaces subscriptions, rules and preferences. One-time imports are kept.")
        if model.selection != nil {
            Button { model.stop() } label: {
                TVMenuRowLabel(title: "Stop Playback", systemImage: "stop.fill")
            }
            .buttonStyle(TVMenuRowButtonStyle())
        } else if !model.canRestore {
            TVNoticeBanner(message: "Wait for the update to finish")
        }
        AdaptiveActions {
            Button("Cancel", action: cancel)
                .buttonStyle(TVPillButtonStyle())
            Button("Confirm Restore", role: .destructive) {
                do {
                    try model.restore(p)
                    compact = p.compact
                    notice = "Restored"
                    preview = nil
                    Task { @MainActor in await Task.yield(); previewFocused = true }
                } catch { cancel(); report(error) }
            }
            .buttonStyle(TVPillButtonStyle(isDestructive: true))
            .disabled(!model.canRestore)
        }
    }

    private func cancel() {
        guard let preview else { return }
        _ = try? model.request(["kind": "cancelBackup", "token": preview.token])
        self.preview = nil
        Task { @MainActor in await Task.yield(); previewFocused = true }
    }

    private func create() {
        guard let file else { return }
        work = .create
        notice = nil
        Task {
            defer { work = nil }
            do {
                let reply = try await model.requestAsync(["kind": "createBackup",
                                                          "created": UInt64(Date.now.timeIntervalSince1970),
                                                          "compact": compact])
                guard let document = reply.backup_document else { throw IPTVError.core("invalidBackup") }
                try await Task.detached { try BackupFile.write(document, to: file) }.value
                saved = true
                notice = "Backup saved"
                Task { @MainActor in await Task.yield(); previewFocused = true }
            } catch { report(error) }
        }
    }

    private func inspect() {
        guard let file else { return }
        work = .inspect
        notice = nil
        Task {
            defer { work = nil }
            do {
                let document = try await Task.detached { try BackupFile.read(file) }.value
                guard self.file == file else { return }
                preview = try model.inspectBackup(document)
            } catch { report(error) }
        }
    }

    private func report(_ error: Error) {
        switch error {
        case IPTVError.core("credentialUnavailable"): notice = "Can’t access local credentials"
        case IPTVError.core("backupLimit"): notice = "Backup exceeds 16 MB"
        case IPTVError.core("backupConflict"): notice = "Subscription conflicts with a local list"
        case IPTVError.core("backupVersion"): notice = "Unsupported backup version"
        case IPTVError.core("invalidBackup"): notice = "Backup is damaged"
        case IPTVError.core("staleBackup"): notice = "Data changed. Preview again."
        case IPTVError.core("backupBusy"): notice = "Wait for the update to finish"
        default: notice = "Can’t read or save the backup"
        }
    }
}
