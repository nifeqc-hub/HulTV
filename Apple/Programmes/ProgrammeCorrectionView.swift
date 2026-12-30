import SwiftUI

struct ProgrammeCorrectionView: View {
    let model: LibraryModel
    let close: () -> Void
    @State private var ownedToken: UInt64?
    @State private var query = ""
    @State private var category = ""
    @State private var confirmRemoval = false

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            TVPanelHeader(title: "Correct Show", systemImage: "pencil.and.list.clipboard")
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 14) {
                    if let menu = model.programmeCorrection {
                        VStack(alignment: .leading, spacing: 6) {
                            Text(verbatim: menu.title)
                                .font(AppTheme.Typography.rowTitleEmphasized)
                                .foregroundStyle(AppTheme.primaryText)
                            Text(verbatim: menu.channel + " · " + menu.source)
                                .font(AppTheme.Typography.rowDetail)
                                .foregroundStyle(AppTheme.secondaryText)
                            if let current = menu.current {
                                Text(verbatim: current.target.name + " · " + current.target.category)
                                    .font(AppTheme.Typography.rowDetail)
                                    .foregroundStyle(AppTheme.primaryText)
                            }
                        }
                        .padding(14)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(AppTheme.subtleFill, in: RoundedRectangle(cornerRadius: 14, style: .continuous))

                        AdaptiveActions {
                            if let current = menu.current, current.featured {
                                Button("Remove from Featured") { confirmRemoval = true }
                                    .buttonStyle(TVPillButtonStyle(isDestructive: true))
                            }
                            if let current = menu.current, current.category_overridden {
                                Button("Restore Default Category") { apply(["operation": "category"]) }
                                    .buttonStyle(TVPillButtonStyle())
                            }
                            if menu.has_manual {
                                Button("Restore Automatic Recognition") { apply(["operation": "automatic"]) }
                                    .buttonStyle(TVPillButtonStyle())
                            }
                        }
                        HStack(spacing: 12) {
                            TextField("Find Correct Show", text: $query)
                                .font(AppTheme.Typography.rowTitle)
                                .onSubmit(search)
                            Button("Find", action: search).buttonStyle(TVPillButtonStyle(isSelected: true))
                        }
                        ForEach(menu.options) { target in
                            Button {
                                apply(["operation": "assign", "target": target.id])
                            } label: {
                                TVDynamicRowLabel(title: target.name, detail: target.category)
                            }
                            .buttonStyle(TVMenuRowButtonStyle())
                            .accessibilityLabel(target.name + " · " + target.category)
                        }
                        TextField("Programme Category", text: $category).font(AppTheme.Typography.rowTitle)
                        ForEach(menu.categories, id: \.self) { name in
                            Button { category = name } label: {
                                TVDynamicRowLabel(title: name, active: category == name, showCheckmarkSlot: true)
                            }
                            .buttonStyle(TVMenuRowButtonStyle(isSelected: category == name))
                        }
                        AdaptiveActions {
                            Button(LocalizedStringKey(menu.current == nil ? "Add as Featured Programme" : "Save Category")) {
                                let operation = menu.current == nil ? "feature" : "category"
                                let key = menu.current == nil ? "category" : "value"
                                apply(["operation": operation, key: category.trimmingCharacters(in: .whitespacesAndNewlines)])
                            }
                            .buttonStyle(TVPillButtonStyle(isSelected: true))
                            .disabled(category.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                            Button("Back", action: close).buttonStyle(TVPillButtonStyle())
                        }
                    } else {
                        Button("Back", action: close).buttonStyle(TVPillButtonStyle())
                    }
                    if let notice = model.programmeNotice { TVNoticeBanner(message: LocalizedStringKey(notice)) }
                }
                .padding(6)
            }
            .scrollIndicators(.hidden)
        }
        .padding(28)
        .frame(width: 840, alignment: .topLeading)
        .frame(maxHeight: 840, alignment: .topLeading)
        .tvFrostedPanel()
        .padding(AppTheme.Layout.screenInsetVertical)
        .focusSection()
        .onAppear { ownedToken = model.programmeCorrection?.token }
        .onDisappear {
            if let token = ownedToken, model.programmeCorrection?.token == token {
                _ = try? model.request(["kind": "releaseContext", "correction": token])
                model.programmeCorrection = nil
            }
        }
        .alert("Remove from Featured", isPresented: $confirmRemoval) {
            Button("Cancel", role: .cancel) {}
            Button("Remove", role: .destructive) { apply(["operation": "removeFeatured"]) }
        }
    }

    private func search() { model.searchCorrectionTargets(query) }

    private func apply(_ fields: [String: Any]) {
        if model.applyProgrammeCorrection(fields) { close() }
    }
}
