import Foundation

extension LibraryModel {
    func readProgrammeRulesSettings(enabled: Bool? = nil, ordinary: Bool? = nil) {
        var fields: [String: Any] = ["kind": "programmeRulesSettings"]
        fields["enabled"] = enabled
        fields["ordinary_enabled"] = ordinary
        do {
            let reply = try request(fields)
            apply(reply)
            if enabled != nil || ordinary != nil { schedule.changed(.resumed) }
        } catch { editorialError(error) }
    }

    func programmeRuleAction(_ fields: [String: Any]) {
        programmeNotice = nil
        do {
            let reply = try request(fields)
            apply(reply)
            if let packs = reply.programme_packs {
                programmePacks = packs
                if fields["kind"] as? String != "programmePacks" { schedule.changed(.resumed) }
            }
        } catch { editorialError(error) }
    }

    func previewProgrammeRules(address: String) async {
        programmeNotice = nil
        programmePreview = nil
        do {
            let url = try SourceCredential(address: address, username: "", password: "").base
            let result = try await SourceDownload.fetch(url, restrictedOrigin: true)
            try Task.checkCancellation()
            guard let text = result.text else { throw IPTVError.importDownload }
            programmePreview = try request(["kind": "previewProgrammePack", "text": text]).programme_preview
        } catch {
            if !Task.isCancelled {
                editorialError(error)
                readProgrammeRulesSettings()
            }
        }
    }

    func currentProgrammeCorrection() {
        guard let channel = selection, let source = activeProgrammeSource else {
            programmeCorrection = nil
            programmeNotice = IPTVError.core("noProgrammeCorrection").message
            return
        }
        openCorrection(["kind": "nowProgrammeCorrection", "channel": channel.canonical_id ?? channel.id,
                        "source": source, "wall": Self.wallTime])
    }

    func airingCorrection(token: UInt64, programme: String, choice: ProgrammeSummary.Choice) {
        openCorrection(["kind": "openProgrammeCorrection", "token": token, "programme": programme,
                        "channel": choice.id, "source": choice.source_slot])
    }

    func searchCorrectionTargets(_ text: String) {
        guard let menu = programmeCorrection else { return }
        programmeNotice = nil
        do {
            programmeCorrection = try request(["kind": "searchProgrammeCorrection",
                                               "token": menu.token, "text": text]).programme_correction
        } catch { editorialError(error) }
    }

    func applyProgrammeCorrection(_ edit: [String: Any]) -> Bool {
        guard let menu = programmeCorrection else { return false }
        programmeNotice = nil
        do {
            _ = try request(["kind": "applyProgrammeCorrection", "token": menu.token,
                             "wall": Self.wallTime, "edit": edit])
            programmeCorrection = nil
            schedule.changed(.resumed)
            return true
        } catch {
            editorialError(error)
            return false
        }
    }

    private func openCorrection(_ fields: [String: Any]) {
        programmeNotice = nil
        programmeCorrection = nil
        do { programmeCorrection = try request(fields).programme_correction }
        catch { editorialError(error) }
    }

    private func editorialError(_ error: Error) {
        programmeNotice = (error as? IPTVError)?.message ?? "Couldn’t update show or rules."
    }

    private static var wallTime: Int64 { Int64(Date.now.timeIntervalSince1970) }
}

extension LibraryModel {
    func prepareProgrammeLibrary(text: String = "", offset: Int = 0, followedOnly: Bool = false) {
        libraryRead?.cancel()
        libraryRead = Task {
            do {
                let reply = try await requestAsync(["kind": "programmeLibrary", "text": text, "offset": offset,
                                                    "followed_only": followedOnly])
                if !Task.isCancelled { storeProgrammeLibrary(reply.programme_library, followedOnly: followedOnly) }
            } catch { if !Task.isCancelled { editorialError(error) } }
        }
    }

    func readProgrammeLibrary(text: String = "", offset: Int = 0, followedOnly: Bool = false) {
        libraryRead?.cancel()
        programmeNotice = nil
        do {
            let reply = try request(["kind": "programmeLibrary", "text": text, "offset": offset,
                                     "followed_only": followedOnly])
            storeProgrammeLibrary(reply.programme_library, followedOnly: followedOnly)
        } catch { editorialError(error) }
    }

    @discardableResult
    func editLibrary(_ edit: [String: Any], text: String = "", offset: Int = 0, followedOnly: Bool = false) -> Bool {
        guard let library = followedOnly ? followedProgrammes : programmeLibrary else { return false }
        do {
            _ = try request(["kind": "editLibrary", "version": library.version, "edit": edit])
            schedule.changed(.resumed)
            readProgrammeLibrary(text: text, offset: offset, followedOnly: followedOnly)
            return true
        } catch { editorialError(error); return false }
    }

    private func storeProgrammeLibrary(_ library: ProgrammeLibrary?, followedOnly: Bool) {
        if followedOnly { followedProgrammes = library }
        else { programmeLibrary = library }
    }
}
