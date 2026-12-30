import Network
import XCTest

final class RemoteTests: XCTestCase {
    #if targetEnvironment(simulator)
    func testShelfCards() throws {
        var cards: [ShelfCard] = []
        for i in 0..<10 {
            cards = ShelfCard(key: UUID(), title: String(i), poster: UUID(), frame: UUID()).promoted(in: cards)
        }
        XCTAssertEqual(cards.count, 8)
        XCTAssertEqual(cards.compactMap(\.frame).count, 5)
        let second = cards[1]
        cards = second.promoted(in: cards)
        XCTAssertEqual(cards.first, second)
        XCTAssertEqual(Set(cards.map(\.key)).count, 8)
        XCTAssertEqual(ShelfCard.key(for: second.action), second.key)
        XCTAssertNil(ShelfCard.key(for: second.action.appending(queryItems: [URLQueryItem(name: "a", value: "1")])))
        let folder = URL.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        let manifest = folder.appending(path: "cards.json")
        try JSONEncoder().encode(cards).write(to: manifest)
        XCTAssertEqual(ShelfCard.read(at: folder), cards)
        XCTAssertNil(second.image(in: folder))
        let poster = folder.appending(path: second.poster.uuidString + ".jpg")
        try Data([1]).write(to: poster)
        XCTAssertEqual(second.image(in: folder), poster)
        try Data(repeating: 1, count: 32769).write(to: manifest)
        XCTAssertTrue(ShelfCard.read(at: folder).isEmpty)
        try Data("[]!".utf8).write(to: manifest)
        XCTAssertTrue(ShelfCard.read(at: folder).isEmpty)
    }

    @MainActor
    func testExpiredShelfLaunch() {
        let app = XCUIApplication()
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = ""
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)"]
        app.open(URL(string: "iptv-rebuild://channel/00000000-0000-0000-0000-000000000000")!)
        focused("sources.add")
    }

    @MainActor
    private func focusSettingsAfterLaunch(_ firstRow: String) {
        let app = XCUIApplication()
        let add = app.buttons["sources.add"]
        if add.wait(for: \.hasFocus, toEqual: true, timeout: 2) {
            let remote = XCUIRemote.shared
            remote.press(.menu)
            remote.press(.menu)
            let first = app.buttons[firstRow]
            for _ in 0..<6 where !first.hasFocus { remote.press(.up) }
        }
        focused(firstRow)
    }

    @MainActor
    private func openSettingsFromPlayback(_ firstRow: String) {
        let remote = XCUIRemote.shared
        remote.press(.select)
        XCTAssertTrue(XCUIApplication().buttons["playback.settings"].waitForExistence(timeout: 5))
        remote.press(.up)
        focused("playback.settings")
        remote.press(.select)
        focused(firstRow)
    }

    @MainActor
    private func openGeneral(row: Int) {
        let remote = XCUIRemote.shared
        remote.press(.select)
        for _ in 0..<row { remote.press(.down) }
    }

    @MainActor
    private func openDisplay(row: Int) {
        openGeneral(row: 0)
        let remote = XCUIRemote.shared
        remote.press(.select)
        focused("settings.language")
        for _ in 0..<row { remote.press(.down) }
    }

    @MainActor
    private func openAdvanced() {
        let remote = XCUIRemote.shared
        remote.press(.down)
        focused("播放与功能")
        remote.press(.select)
        focused("settings.channelNavigationPage")
        remote.press(.select)
        focused("settings.channelNavigation")
    }

    @MainActor
    private func openRuleLibrary(programme: Bool) {
        let remote = XCUIRemote.shared
        for _ in 0..<(programme ? 4 : 3) { remote.press(.down) }
        focused(programme ? "节目" : "频道")
        remote.press(.select)
        remote.press(.down)
        focused(programme ? "节目规则" : "频道规则")
        remote.press(.select)
    }

    private let interfaceSizes: [(key: String, label: String, scale: CGFloat?)] = [
        ("auto", "Automatic", nil), ("compact", "Compact", 0.9), ("standard", "Standard", 1),
        ("large", "Large", 1.15), ("extraLarge", "Extra Large", 1.3), ("huge", "Huge", 1.45)
    ]

    @MainActor
    func testInterfaceSizeCycleAndPersistence() throws {
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = "#EXTM3U\n#EXTINF:-1,Layout\nhttp://127.0.0.1:1/layout.m3u8"
        app.launchArguments = ["--verify-foreground", "--show-settings", "-AppleLanguages", "(en)", "-interfaceLanguage", "en"]
        defer { app.terminate() }
        let button = app.buttons["settings.interfaceSize"]
        func openSize() {
            app.launch()
            focused("General Settings")
            remote.press(.select)
            focused("settings.language")
            for _ in 0..<8 where !button.hasFocus { remote.press(.down) }
            focused("settings.interfaceSize")
        }
        openSize()
        let labels = interfaceSizes.map(\.label)
        let start = try XCTUnwrap(labels.firstIndex(of: try XCTUnwrap(button.value as? String)))
        for offset in 1...labels.count {
            let index = (start + offset) % labels.count
            remote.press(.select)
            let label = labels[index]
            let updated = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == %@", label), object: button)
            wait(for: [updated], timeout: 4)
            focused("settings.interfaceSize")
            XCTAssertTrue(app.frame.contains(button.frame))
            XCTAssertFalse(button.frame.isEmpty)
            if offset == 1 {
                app.terminate()
                openSize()
                XCTAssertEqual(button.value as? String, label)
            }
        }
        remote.press(.up)
        focused("settings.appearanceMode")
    }

    @MainActor
    func testPlaybackCornersAtEveryInterfaceSize() {
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = "#EXTM3U\n#EXTINF:-1,Layout\nhttp://127.0.0.1:1/layout.m3u8"
        for size in interfaceSizes {
            app.launchArguments = ["--verify-foreground", "-AppleLanguages", "(en)", "-interfaceLanguage", "en",
                                   "-interfaceSize", size.key, "-showHudChannelCard", "YES", "-showHudGuideCard", "YES",
                                   "-manualSourceSelection", "YES", "-manualEngineSelection", "YES",
                                   "-captions.feature.subtitles", "YES", "-captions.feature.translation", "YES"]
            app.launch()
            defer { app.terminate() }
            focused("live.remote")
            // The live remote fills the system safe area outside the scaled interface.
            let screen = app.frame
            let safe = app.buttons["live.remote"].frame
            XCTAssertFalse(safe.isEmpty, size.label)
            let margin = max(min(screen.width, screen.height) * 0.10,
                             safe.minX - screen.minX, screen.maxX - safe.maxX,
                             safe.minY - screen.minY, screen.maxY - safe.maxY)
            let bounds = screen.insetBy(dx: margin, dy: margin)
            XCTAssertFalse(bounds.isEmpty, size.label)
            remote.press(.select)
            focused("playback.guideSummary")
            let focusedGuide = app.buttons["playback.guideSummary"].frame
            remote.press(.up)
            focused("playback.settings")
            let focusedSettings = app.buttons["playback.settings"].frame
            remote.press(.left)
            focused("playback.channelInfo")
            let focusedChannel = app.buttons["playback.channelInfo"].frame
            remote.press(.right)
            focused("playback.settings")
            remote.press(.down)
            focused("playback.guideSummary")
            // Park focus on an interior button so all four corners are at rest.
            for id in ["playback.translation", "playback.captions", "playback.engine"] {
                remote.press(.left)
                focused(id)
            }
            let channel = app.buttons["playback.channelInfo"].frame
            let settings = app.buttons["playback.settings"].frame
            let source = app.buttons["playback.sources"].frame
            let translation = app.buttons["playback.translation"].frame
            let guide = app.buttons["playback.guideSummary"].frame
            remote.press(.left)
            focused("playback.sources")
            let focusedSource = app.buttons["playback.sources"].frame
            for frame in [channel, focusedChannel] {
                XCTAssertEqual(frame.minX, bounds.minX, accuracy: 2, size.label)
                XCTAssertEqual(frame.minY, bounds.minY, accuracy: 2, size.label)
            }
            for frame in [settings, focusedSettings] {
                XCTAssertEqual(frame.maxX, bounds.maxX, accuracy: 2, size.label)
                XCTAssertEqual(frame.minY, bounds.minY, accuracy: 2, size.label)
            }
            for frame in [source, focusedSource] {
                XCTAssertEqual(frame.minX, bounds.minX, accuracy: 2, size.label)
                XCTAssertEqual(frame.maxY, bounds.maxY, accuracy: 2, size.label)
            }
            for frame in [guide, focusedGuide] {
                XCTAssertEqual(frame.maxX, bounds.maxX, accuracy: 2, size.label)
                XCTAssertEqual(frame.maxY, bounds.maxY, accuracy: 2, size.label)
                XCTAssertLessThan(translation.maxX, frame.minX, size.label)
            }
            // The focus target above the last circle changes its hit area, not the bottom edge.
            XCTAssertEqual(translation.maxY, bounds.maxY, accuracy: 2, size.label)
            XCTAssertLessThan(channel.maxX, settings.minX, size.label)
            XCTAssertEqual(channel.height, settings.height, accuracy: 2, size.label)
            XCTAssertEqual(guide.height, settings.height, accuracy: 2, size.label)
            if let scale = size.scale {
                XCTAssertEqual(settings.height, 86 * scale, accuracy: 2, size.label)
            }
        }
    }

    @MainActor
    func testSettingsHierarchyRestoresFocus() {
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = ""
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)", "-interfaceLanguage", "zh-Hans"]
        app.launch()
        focusSettingsAfterLaunch("通用设置")
        remote.press(.select)
        focused("settings.language")
        let backup = app.buttons["备份与恢复"]
        for _ in 0..<10 where !backup.hasFocus { remote.press(.down) }
        focused("备份与恢复")
        remote.press(.menu)
        focused("通用设置")
        openAdvanced()
        if app.buttons["settings.channelStyle"].exists {
            remote.press(.down)
            focused("settings.channelStyle")
            remote.press(.select)
            XCTAssertTrue(app.staticTexts["频道导航样式"].waitForExistence(timeout: 4))
            for style in ["自动模式", "仅频道", "简洁模式", "完整模式"] {
                XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label CONTAINS %@", style)).firstMatch.exists)
            }
            remote.press(.menu)
            focused("settings.channelStyle")
        }
        remote.press(.menu)
        focused("settings.channelNavigationPage")
        remote.press(.menu)
        focused("播放与功能")
        remote.press(.down)
        focused("字幕与翻译")
        remote.press(.select)
        focused("settings.captionStyle")
        remote.press(.menu)
        focused("字幕与翻译")
        remote.press(.down)
        focused("频道")
        remote.press(.select)
        focused("频道来源")
        remote.press(.down)
        focused("频道规则")
        remote.press(.down)
        focused("频道选择")
        remote.press(.select)
        focused("已选频道")
        XCTAssertFalse(app.textFields.firstMatch.exists)
        remote.press(.menu)
        focused("频道选择")
        remote.press(.menu)
        focused("频道")
        remote.press(.down)
        focused("节目")
        remote.press(.select)
        focused("节目来源")
        remote.press(.down)
        focused("节目规则")
        remote.press(.down)
        focused("节目选择")
        remote.press(.select)
        focused("已选节目")
        XCTAssertFalse(app.textFields.firstMatch.exists)
        remote.press(.select)
        XCTAssertTrue(app.staticTexts["暂无关注的节目"].waitForExistence(timeout: 5))
        remote.press(.menu)
        focused("已选节目")
        remote.press(.menu)
        focused("节目选择")
        remote.press(.menu)
        focused("节目")
        remote.press(.down)
        focused("关于")
        remote.press(.select)
        XCTAssertTrue(app.staticTexts["about.version"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts["about.version"].label.hasPrefix("TVL "))
        XCTAssertTrue(app.staticTexts["Open Source Licenses"].exists)
        XCTAssertFalse(app.buttons["返回"].exists)
        let lastLicense = app.descendants(matching: .any)
            .matching(NSPredicate(format: "label BEGINSWITH %@", "Rust crates")).firstMatch
        for _ in 0..<18 where !lastLicense.hasFocus { remote.press(.down) }
        XCTAssertTrue(lastLicense.hasFocus)
        remote.press(.menu)
        focused("关于")
    }

    @MainActor
    func testPreviewMinimalModeCanBeCancelled() {
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = ""
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)", "-interfaceLanguage", "zh-Hans", "-minimalMode", "off"]
        app.launch()
        focusSettingsAfterLaunch("通用设置")
        openGeneral(row: 0)
        focused("settings.language")
        remote.press(.up)
        focused("settings.minimal")
        remote.press(.select)
        focused("settings.minimal.off")
        XCTAssertTrue(app.staticTexts["两种极简模式都会关闭字幕、翻译、节目规则和开机音效。"].exists)
        remote.press(.down)
        focused("settings.minimal.single")
        remote.press(.menu)
        focused("settings.minimal")
        remote.press(.select)
        focused("settings.minimal.off")
    }

    @MainActor
    func testTranslationSettingsPage() {
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = ""
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)", "-interfaceLanguage", "zh-Hans",
                               "-captions.feature.subtitles", "NO", "-captions.feature.translation", "NO"]
        app.launch()
        focusSettingsAfterLaunch("通用设置")
        remote.press(.down)
        remote.press(.down)
        focused("字幕与翻译")
        remote.press(.select)
        focused("settings.captionStyle")
        remote.press(.select)
        focused("settings.subtitlesFeature")
        remote.press(.down)
        focused("settings.subtitlesFeature")
        XCTAssertFalse(app.buttons["字幕样式"].exists)
        remote.press(.menu)
        focused("settings.captionStyle")
        remote.press(.down)
        focused("settings.translation")
        remote.press(.select)
        XCTAssertTrue(app.staticTexts["翻译"].waitForExistence(timeout: 4))
        XCTAssertFalse(app.staticTexts["高级设置"].exists)
        focused("settings.translationFeature")
        remote.press(.down)
        focused("settings.translationFeature")
        XCTAssertFalse(app.buttons["translation.method"].isEnabled)
        remote.press(.select)
        XCTAssertTrue(app.buttons["translation.method"].wait(for: \.isEnabled, toEqual: true, timeout: 4))
        remote.press(.down)
        focused("translation.method")
        remote.press(.select)
        XCTAssertTrue(app.staticTexts["翻译方式"].waitForExistence(timeout: 4))
        focused("本地")
        Thread.sleep(forTimeInterval: 0.35)
        XCTAssertTrue(app.buttons["本地"].hasFocus)
        remote.press(.menu)
        focused("translation.method")
        remote.press(.down)
        focused("translation.service")
        remote.press(.down)
        focused("translation.advanced")
        remote.press(.select)
        focused("translation.delay")
        remote.press(.select)
        let manual = app.buttons["translation.delay.manual"]
        if !manual.wait(for: \.hasFocus, toEqual: true, timeout: 1) {
            focused("translation.delay.auto")
            remote.press(.down)
        }
        focused("translation.delay.manual")
        remote.press(.select)
        XCTAssertTrue(app.buttons["translation.seconds.0"].waitForExistence(timeout: 4))
        remote.press(.menu)
        focused("translation.delay.manual")
        remote.press(.menu)
        focused("translation.delay")
        remote.press(.down)
        focused("translation.delay.cache")
        remote.press(.select)
        XCTAssertTrue(app.buttons["translation.cache.500"].waitForExistence(timeout: 4))
        remote.press(.menu)
        focused("translation.delay.cache")
        remote.press(.menu)
        focused("translation.advanced")
        remote.press(.up)
        focused("translation.service")
        remote.press(.select)
        let testButton = app.buttons["translation.test"]
        for _ in 0..<10 {
            if testButton.hasFocus { break }
            remote.press(.up)
        }
        focused("translation.test")
        remote.press(.select)
        XCTAssertTrue(app.staticTexts["测试失败，当前翻译方式暂不可用。"].waitForExistence(timeout: 4))
        remote.press(.menu)
        focused("translation.service")
        remote.press(.menu)
        focused("settings.translation")
    }

    @MainActor
    func testSourceEditorRestoresDeepSourceFocus() {
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = ""
        app.launchEnvironment["IPTV_REMOTE_SOURCE_COUNT"] = "12"
        app.launchArguments = ["-AppleLanguages", "(en)", "-interfaceLanguage", "en"]
        app.launch()
        defer { app.terminate() }
        focused("General Settings")
        for _ in 0..<3 { remote.press(.down) }
        focused("Channels")
        remote.press(.select)
        remote.press(.select)
        focused("sources.add")
        for _ in 0..<10 { remote.press(.down) }
        focused("sources.card.10")
        remote.press(.select)
        XCTAssertFalse(app.buttons["sources.add"].exists)
        remote.press(.menu)
        focused("sources.card.10")
        remote.press(.down)
        focused("sources.card.11")
    }

    @MainActor
    func testLanguageChoice() {
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = ""
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)"]
        func openLanguage() {
            openDisplay(row: 0)
            remote.press(.select)
        }
        app.launch()
        focusSettingsAfterLaunch("通用设置")
        openLanguage()
        focused("跟随系统")
        let options = [("简体中文", "应用语言"), ("繁體中文", "應用程式語言"),
                       ("English", "App Language"), ("Español", "Idioma de la aplicación"),
                       ("한국어", "앱 언어"), ("Deutsch", "App-Sprache"),
                       ("Français", "Langue de l’application"), ("Italiano", "Lingua dell’app"),
                       ("日本語", "アプリの言語")]
        for (name, title) in options {
            remote.press(.down)
            remote.press(.select)
            focused(name)
            XCTAssertTrue(app.staticTexts[title].waitForExistence(timeout: 4))
            XCTAssertTrue(app.buttons[name].isSelected)
        }
        for _ in 0..<6 { remote.press(.up) }
        remote.press(.select)
        focused("English")
        XCTAssertTrue(app.buttons["System Default"].exists)
        remote.press(.menu)
        focused("settings.language")
        remote.press(.down)
        focused("settings.region")
        remote.press(.select)
        focused("System Default")
        for _ in 0..<7 { remote.press(.down) }
        remote.press(.select)
        focused("United States")
        XCTAssertTrue(app.buttons["United States"].isSelected)
        remote.press(.menu)
        focused("settings.region")
        app.terminate()
        app.launch()
        focusSettingsAfterLaunch("General Settings")
        openLanguage()
        focused("English")
        for _ in 0..<3 { remote.press(.up) }
        remote.press(.select)
        focused("跟随系统")
        XCTAssertTrue(app.staticTexts["应用语言"].waitForExistence(timeout: 4))
        remote.press(.menu)
        focused("settings.language")
        remote.press(.down)
        remote.press(.select)
        focused("美国")
        XCTAssertTrue(app.buttons["美国"].isSelected)
        for _ in 0..<7 { remote.press(.up) }
        remote.press(.select)
        focused("跟随系统")
        remote.press(.menu)
        focused("settings.region")
    }

    @MainActor
    func testSettingsLanguages() {
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = ""
        let languages = [
            ("de", "Allgemeine Einstellungen", "Sichern und wiederherstellen", "Backup erstellen", "Vorschau", "Abbrechen", "Wiederherstellen"),
            ("fr", "Réglages généraux", "Sauvegarde et restauration", "Sauvegarder", "Aperçu", "Annuler", "Restaurer"),
            ("es", "Ajustes generales", "Copia y restauración", "Crear copia", "Vista previa", "Cancelar", "Restaurar"),
            ("it", "Impostazioni generali", "Backup e ripristino", "Crea backup", "Anteprima", "Annulla", "Ripristina"),
            ("en", "General Settings", "Backup and Restore", "Create Backup", "Preview Restore", "Cancel", "Confirm Restore"),
            ("ja", "一般設定", "バックアップと復元", "バックアップを作成", "復元内容を確認", "キャンセル", "復元する"),
            ("ko", "일반 설정", "백업 및 복원", "백업 생성", "복원 미리보기", "취소", "복원 확인"),
            ("zh-Hant", "一般設定", "備份與還原", "建立備份", "預覽還原", "取消", "確認還原"),
            ("zh-Hans", "通用设置", "备份与恢复", "创建备份", "预览恢复", "取消", "确认恢复"),
        ]
        var englishFrame: CGRect?
        for (language, general, backup, create, inspect, cancel, restore) in languages {
            app.launchArguments = ["-AppleLanguages", "(\(language))"]
            app.launchEnvironment["IPTV_BACKUP_TEST"] = UUID().uuidString
            app.launch()
            focusSettingsAfterLaunch(general)
            openGeneral(row: 1)
            focused(backup)
            let row = app.buttons[backup].frame
            XCTAssertFalse(row.isEmpty)
            XCTAssertTrue(app.frame.contains(row))
            print("Settings row", language, row)
            if language == "en" { englishFrame = row }
            if language == "zh-Hans", let englishFrame {
                XCTAssertEqual(row.minX, englishFrame.minX, accuracy: 2)
                XCTAssertEqual(row.width, englishFrame.width, accuracy: 2)
            }
            remote.press(.select)
            focused(create)
            remote.press(.select)
            focused(inspect)
            remote.press(.select)
            focused(cancel)
            remote.press(.down)
            focused(restore)
            remote.press(.menu)
            focused(inspect)
            remote.press(.menu)
            focused(backup)
            remote.press(.menu)
            remote.press(.menu)
            focused("live.remote")
            remote.press(.select)
            focused("playback.engine")
            remote.press(.menu)
            focused("live.remote")
            app.terminate()
        }
    }

    @MainActor
    func testLocalBackup() {
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = ""
        app.launchEnvironment["IPTV_BACKUP_TEST"] = UUID().uuidString
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)"]
        app.launch()
        focusSettingsAfterLaunch("通用设置")
        openGeneral(row: 1)
        focused("备份与恢复")
        remote.press(.select)
        focused("创建备份")
        XCTAssertFalse(app.buttons["预览恢复"].exists)
        remote.press(.select)
        focused("预览恢复")
        remote.press(.up)
        focused("创建备份")
        remote.press(.select)
        focused("取消")
        remote.press(.down)
        focused("替换备份")
        remote.press(.select)
        focused("预览恢复")
        app.terminate()
        app.launch()
        focusSettingsAfterLaunch("通用设置")
        openGeneral(row: 1)
        remote.press(.select)
        focused("创建备份")
        remote.press(.down)
        focused("预览恢复")
        remote.press(.select)
        focused("取消")
        remote.press(.menu)
        focused("预览恢复")
        remote.press(.select)
        focused("取消")
        remote.press(.down)
        focused("确认恢复")
        remote.press(.select)
        XCTAssertTrue(app.staticTexts["已恢复"].waitForExistence(timeout: 4))
        remote.press(.menu)
        focused("备份与恢复")
    }

    @MainActor
    private func focused(_ name: String, line: UInt = #line) {
        let button = XCUIApplication().buttons[name]
        XCTAssertTrue(button.wait(for: \.hasFocus, toEqual: true, timeout: 5), "\(name)\n\(XCUIApplication().debugDescription)", line: line)
    }

    @MainActor
    func testSubtitleRemote() throws {
        try checkSubtitleMenu(hasTracks: false)
    }

    @MainActor
    func testEngineSubtitleRemote() throws {
        try checkSubtitleMenu(hasTracks: true)
    }

    @MainActor
    private func focusPlaybackSourceFromGuide() {
        let remote = XCUIRemote.shared
        let source = XCUIApplication().buttons["playback.sources"]
        focused("playback.guideSummary")
        for _ in 0..<4 {
            if source.hasFocus { break }
            remote.press(.left)
        }
        focused("playback.sources")
    }

    @MainActor
    func testTranslationPopoverMovesBackUpAfterDiagnostics() throws {
        try XCTSkipUnless(ProcessInfo.processInfo.environment["IPTV_CAPTION_TEST"] == "1")
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = "#EXTM3U\n#EXTINF:-1,CaptionFixture\nhttp://127.0.0.1:18769/master.m3u8"
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)", "-interfaceLanguage", "zh-Hans",
                               "-manualSourceSelection", "YES", "-manualEngineSelection", "YES",
                               "-captions.feature.subtitles", "NO", "-captions.feature.translation", "YES"]
        app.launch()
        defer { app.terminate() }

        focused("CaptionFixture")
        remote.press(.select)
        remote.press(.menu)
        focused("live.remote")
        remote.press(.select)
        focusPlaybackSourceFromGuide()
        XCTAssertFalse(app.buttons["playback.captions"].exists)
        for button in ["playback.engine", "playback.translation"] {
            remote.press(.right)
            focused(button)
        }
        remote.press(.select)
        focused("playback.captionToggle")
        remote.press(.down)
        focused("playback.captionLanguage")
        remote.press(.down)
        focused("playback.captionDiagnostics")
        remote.press(.up)
        focused("playback.captionLanguage")
        remote.press(.up)
        focused("playback.captionToggle")
        remote.press(.down)
        remote.press(.down)
        remote.press(.select)
        focused("playback.captionDuration.2")
        remote.press(.down)
        focused("playback.captionDuration.5")
        remote.press(.up)
        focused("playback.captionDuration.2")
        remote.press(.menu)
        focused("playback.captionDiagnostics")
        remote.press(.up)
        focused("playback.captionLanguage")
        remote.press(.menu)
        focused("playback.translation")
    }

    @MainActor
    func testPlaybackStatusIdleDismissal() async throws {
        try XCTSkipUnless(ProcessInfo.processInfo.environment["IPTV_CAPTION_TEST"] == "1")
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = "#EXTM3U\n#EXTINF:-1,CH 243 · CaptionFixture\nhttp://127.0.0.1:18769/master.m3u8"
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)", "-interfaceLanguage", "zh-Hans",
                               "-manualSourceSelection", "YES", "-manualEngineSelection", "YES",
                               "-captions.feature.subtitles", "YES", "-captions.feature.translation", "YES"]
        app.launch()
        defer { app.terminate() }

        focused("CH 243 · CaptionFixture")
        remote.press(.select)
        remote.press(.menu)
        focused("live.remote")
        remote.press(.select)
        focused("playback.guideSummary")
        remote.press(.left)
        focused("playback.translation")
        remote.press(.left)
        focused("playback.captions")
        remote.press(.up)
        focused("playback.channelInfo")
        remote.press(.down)
        focused("playback.captions")
        remote.press(.right)
        focused("playback.translation")
        remote.press(.right)
        focused("playback.guideSummary")
        remote.press(.up)
        focused("playback.settings")
        remote.press(.left)
        focused("playback.channelInfo")
        remote.press(.down)
        focused("playback.translation")
        remote.press(.right)
        focused("playback.guideSummary")
        focusPlaybackSourceFromGuide()
        XCTAssertEqual(app.buttons["playback.channelInfo"].value as? String, "CaptionFixture")
        try await Task.sleep(for: .seconds(7))
        remote.press(.right)
        focused("playback.engine")
        try await Task.sleep(for: .seconds(4))
        XCTAssertTrue(app.buttons["playback.engine"].exists, "A remote press must restart the main-panel deadline")
        XCTAssertTrue(app.buttons["live.remote"].waitForExistence(timeout: 10))
        focused("live.remote")

        remote.press(.select)
        focusPlaybackSourceFromGuide()
        for button in ["playback.engine", "playback.captions", "playback.translation"] {
            remote.press(.right)
            focused(button)
        }
        remote.press(.select)
        focused("playback.captionToggle")
        try await Task.sleep(for: .seconds(12))
        XCTAssertTrue(app.buttons["playback.captionToggle"].exists, "A submenu must stay open beyond the main-panel timeout")
        XCTAssertTrue(app.buttons["live.remote"].waitForExistence(timeout: 12))
        focused("live.remote")
    }

    @MainActor
    private func checkSubtitleMenu(hasTracks: Bool) throws {
        try XCTSkipUnless(ProcessInfo.processInfo.environment["IPTV_CAPTION_TEST"] == "1")
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        let master = hasTracks ? "master" : "plain"
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = "#EXTM3U\n#EXTINF:-1,CaptionFixture\nhttp://127.0.0.1:18769/\(master).m3u8"
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)", "-manualSourceSelection", "YES",
                               "-manualEngineSelection", "YES", "-captions.feature.subtitles", "YES"]
        app.launch()
        defer { app.terminate() }
        focused("CaptionFixture")
        remote.press(.select)
        remote.press(.menu)
        focused("live.remote")
        remote.press(.select)
        focusPlaybackSourceFromGuide()
        remote.press(.right)
        focused("playback.engine")
        remote.press(.right)
        focused("playback.captions")
        remote.press(.select)
        if hasTracks {
            focused("关闭字幕")
            for name in ["Bilingual", "English", "Chinese", "Bilingual + English", "Chinese + English"] {
                remote.press(.down)
                focused(name)
            }
            remote.press(.select)
            focused("playback.captions")
            return
        }
        focused("AVPlayer")
        remote.press(.select)
        focused("live.remote")
        remote.press(.select)
        focusPlaybackSourceFromGuide()
        remote.press(.right)
        remote.press(.right)
        focused("playback.captions")
        remote.press(.select)
        focused("关闭字幕")
        remote.press(.menu)
        focused("playback.captions")
    }

    @MainActor
    func testEngineRemote() throws {
        try XCTSkipUnless(ProcessInfo.processInfo.environment["IPTV_ENGINE_TEST"] == "1")
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = """
        #EXTM3U
        #EXTINF:-1 tvg-id="1",Fixed
        http://127.0.0.1:18768/fixed/master.m3u8
        """
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)", "-manualSourceSelection", "YES",
                               "-manualEngineSelection", "YES"]
        app.launch()
        focused("Fixed")
        remote.press(.select)
        remote.press(.menu)
        for target in ["TVEngine", "AVPlayer", "TVEngine"] {
            focused("live.remote")
            remote.press(.select)
            focusPlaybackSourceFromGuide()
            let choice = app.buttons["playback.engine"]
            XCTAssertTrue(choice.waitForExistence(timeout: 8))
            remote.press(.right)
            focused("playback.engine")
            remote.press(.select)
            focused(target == "TVEngine" ? "AVPlayer" : "TVEngine")
            remote.press(target == "TVEngine" ? .down : .up)
            focused(target)
            remote.press(.select)
        }
        focused("live.remote")
        app.terminate()
    }

    @MainActor
    func testRuleLibraries() {
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = ""
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)"]
        app.launch()
        focusSettingsAfterLaunch("通用设置")
        for programme in [false, true] {
            openRuleLibrary(programme: programme)
            focused("rules.add")
            if !programme {
                XCTAssertTrue(app.staticTexts["没有匹配的频道"].waitForExistence(timeout: 5))
                XCTAssertTrue(app.buttons["rules.pack."].exists)
                XCTAssertTrue(app.buttons["rules.pack.builtin.channels.2"].exists)
            }
            XCTAssertFalse(app.textFields.firstMatch.exists)
            remote.press(.select)
            focused("局域网导入")
            XCTAssertTrue(app.buttons["预览规则包"].exists)
            remote.press(.menu)
            focused("rules.add")
            remote.press(.menu)
            focused(programme ? "节目规则" : "频道规则")
            remote.press(.menu)
            for _ in 0..<(programme ? 4 : 3) { remote.press(.up) }
            focused("通用设置")
        }
    }

    @MainActor
    func testRuleBrowsers() throws {
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        let stamp = DateFormatter()
        stamp.locale = Locale(identifier: "en_US_POSIX")
        stamp.timeZone = TimeZone(secondsFromGMT: 0)
        stamp.dateFormat = "yyyyMMddHHmmss"
        let start = stamp.string(from: Date.now.addingTimeInterval(-600))
        let stop = stamp.string(from: Date.now.addingTimeInterval(2400))
        let labels = ["新闻", "体育", "电影", "纪录片", "综艺", "财经", "新闻", "新闻", "体育"]
        let names = ["Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot", "Golf", "Hotel", "India"]
        func json(_ value: Any) throws -> String {
            String(decoding: try JSONSerialization.data(withJSONObject: value), as: UTF8.self)
        }
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = "#EXTM3U\n" + names.indices.map {
            "#EXTINF:-1 tvg-id=\"id\($0)\",\(names[$0])\nhttp://127.0.0.1:1/\($0).m3u8\n"
        }.joined() + "#EXTINF:-1 tvg-id=\"health\",CCTV健康\nhttp://127.0.0.1:1/health.m3u8\n"
        let channels = names.indices.map { i in
            ["field":"channelId", "equals":"id\(i)",
             "target":["key":"id\(i)", "name":names[i], "group":labels[i]]] as [String: Any]
        }
        app.launchEnvironment["IPTV_REMOTE_RULES"] = try json([
            "version":1, "id":"local", "name":"本地频道", "rules":channels])
        let categories = (0..<6).map { ["id":"c\($0)", "path":[labels[$0]]] as [String: Any] }
        let rules = (0..<6).map { i in
            ["id":"s\(i)", "name":"Show \(i)", "category":"c\(i)", "aliases":[],
             "fields":["title"], "mode":"exact", "presentation":"programme"] as [String: Any]
        }
        app.launchEnvironment["IPTV_REMOTE_PROGRAMME_RULES"] = try json([
            "version":1, "kind":"programme", "id":"local", "name":"节目指南", "contentVersion":"1",
            "categories":categories, "rules":rules])
        let stations = names.indices.map { "<channel id=\"id\($0)\"><display-name>\(names[$0])</display-name></channel>" }
        let airings = names.indices.map { i in
            "<programme channel=\"id\(i)\" start=\"\(start) +0000\" stop=\"\(stop) +0000\"><title>Show \(labels.firstIndex(of: labels[i])!)</title></programme>"
        }
        app.launchEnvironment["IPTV_REMOTE_GUIDE"] = "<tv>" + stations.joined() + airings.joined() + "</tv>"
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)"]
        app.launch()
        // Mainland precedes the fixture pack’s unspecified region.
        focused("CCTV健康")
        remote.press(.menu)
        focused("live.remote")
        openSettingsFromPlayback("通用设置")
        for programme in [false, true] {
            openRuleLibrary(programme: programme)
            focused("rules.pack.local")
            let stat = programme ? "6 个分类" : "6 个分组"
            XCTAssertTrue(app.staticTexts[stat].waitForExistence(timeout: 6), app.debugDescription)
            XCTAssertTrue(app.staticTexts["9 个频道"].exists)
            remote.press(programme ? .down : .right)
            focused("rules.group.新闻")
            remote.press(.select)
            focused("rules.back")
            let detail = programme ? "Show 0" : "Alpha"
            XCTAssertTrue(app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", detail)).firstMatch.waitForExistence(timeout: 5))
            remote.press(.menu)
            focused("rules.group.新闻")
            remote.press(.menu)
            focused("rules.pack.local")
            remote.press(.select)
            focused("rules.detail.edit")
            XCTAssertFalse(app.buttons["上移"].exists)
            remote.press(.select)
            XCTAssertTrue(app.staticTexts["编辑规则包"].waitForExistence(timeout: 4))
            remote.press(.menu)
            focused("rules.detail.edit")
            remote.press(.menu)
            focused("rules.pack.local")
            remote.press(programme ? .right : .down)
            if programme {
                focused("rules.pack.")
                XCTAssertFalse(app.buttons["rules.manage"].exists)
                XCTAssertTrue(app.buttons["rules.group.新闻"].waitForExistence(timeout: 5))
            } else {
                focused("rules.pack.builtin.channels.2")
                XCTAssertFalse(app.buttons["rules.pack."].exists)
                XCTAssertFalse(app.buttons["rules.manage"].exists)
                XCTAssertTrue(app.buttons["rules.group.健康"].waitForExistence(timeout: 5))
                remote.press(.select)
                focused("rules.group.健康")
                remote.press(.select)
                focused("rules.back")
                XCTAssertTrue(app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", "CCTV健康")).firstMatch.waitForExistence(timeout: 5))
                remote.press(.menu)
                focused("rules.group.健康")
                remote.press(.menu)
                focused("rules.pack.builtin.channels.2")
            }
            remote.press(.menu)
            focused(programme ? "节目规则" : "频道规则")
            remote.press(.menu)
            for _ in 0..<(programme ? 4 : 3) { remote.press(.up) }
            focused("通用设置")
        }
    }

    @MainActor
    func testStartupSoundPreference() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = ""
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)"]
        defer { app.terminate() }
        func openSound() {
            app.launch()
            focusSettingsAfterLaunch("通用设置")
            openGeneral(row: 0)
            let target = app.buttons["settings.startupSound"]
            for _ in 0..<10 where !target.hasFocus { XCUIRemote.shared.press(.down) }
            focused("settings.startupSound")
        }
        openSound()
        let sound = app.buttons["settings.startupSound"]
        let initial = sound.value as? String
        XCTAssertTrue(initial == "已开启" || initial == "已关闭")
        let changed = initial == "已开启" ? "已关闭" : "已开启"
        XCUIRemote.shared.press(.select)
        XCTAssertEqual(sound.value as? String, changed)
        app.terminate()
        openSound()
        XCTAssertEqual(sound.value as? String, changed)
        XCUIRemote.shared.press(.select)
        XCTAssertEqual(sound.value as? String, initial)
    }

    @MainActor
    func testColdStartRemote() throws {
        continueAfterFailure = false
        let queue = DispatchQueue(label: "Cold start fixture")
        let listener = try NWListener(using: .tcp)
        defer { listener.cancel() }
        let ready = expectation(description: "Listening")
        listener.stateUpdateHandler = { if case .ready = $0 { ready.fulfill() } }
        listener.newConnectionHandler = { connection in
            connection.start(queue: queue)
            queue.asyncAfter(deadline: .now() + 15) { connection.cancel() }
        }
        listener.start(queue: queue)
        wait(for: [ready], timeout: 5)
        let port = try XCTUnwrap(listener.port)
        let app = XCUIApplication()
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = """
        #EXTM3U
        #EXTINF:-1,Waiting
        http://127.0.0.1:\(port.rawValue)/master.m3u8
        """
        app.launchArguments = ["--verify-foreground", "-AppleLanguages", "(zh-Hans)"]
        app.launch()
        defer { app.terminate() }
        focused("live.remote")
        XCUIRemote.shared.press(.left)
        focused("Waiting")
        XCUIRemote.shared.press(.menu)
        focused("live.remote")
        // A stalled request can already be switching engines by the time XCTest
        // returns. The regular playback status must be visible in every case.
        let messages = ["正在打开频道", "正在切换线路", "该频道的线路均不可用。"]
        let badge = app.staticTexts.matching(NSPredicate(format: "label IN %@", messages)).firstMatch
        XCTAssertTrue(badge.waitForExistence(timeout: 2))
    }

    @MainActor
    func testEmptyLibraryRemote() {
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = ""
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)", "-captions.feature.subtitles", "NO",
                               "-captions.feature.translation", "NO"]
        app.launch()
        focused("sources.add")
        remote.press(.select)
        XCTAssertTrue(app.staticTexts["添加或编辑来源"].waitForExistence(timeout: 4))
        remote.press(.menu)
        focused("新增订阅")
        remote.press(.menu)
        focused("频道来源")
        remote.press(.menu)
        focused("频道")
        remote.press(.menu)
        focused("live.remote")
        remote.press(.select)
        focused("sources.add")
        XCTAssertFalse(app.buttons["playback.channelInfo"].exists)
        XCTAssertFalse(app.buttons["playback.captions"].exists)
        XCTAssertFalse(app.buttons["playback.translation"].exists)
        remote.press(.menu)
        focused("频道来源")
        remote.press(.menu)
        focused("频道")
        remote.press(.menu)
        focused("live.remote")
        remote.press(.select, forDuration: 0.8)
        XCTAssertTrue(app.staticTexts["搜索频道或节目"].waitForExistence(timeout: 4))
        XCTAssertFalse(app.buttons["playback.engine"].exists)
        remote.press(.menu)
        focused("live.remote")
        remote.press(.left)
        let directory = app.descendants(matching: .any)["channel.menu"]
        XCTAssertTrue(directory.waitForExistence(timeout: 4))
        XCTAssertFalse(directory.buttons.firstMatch.exists)
        remote.press(.menu)
        focused("live.remote")
        remote.press(.right)
        XCTAssertTrue(app.staticTexts["未来三天暂无匹配节目"].waitForExistence(timeout: 4))
        remote.press(.menu)
        focused("live.remote")
    }

    @MainActor
    func testDisplayChoices() {
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = """
        #EXTM3U
        #EXTINF:-1 tvg-id="a",Alpha
        http://127.0.0.1:1/a.m3u8
        #EXTINF:-1 tvg-id="b",Beta
        http://127.0.0.1:1/b.m3u8
        """
        app.launchEnvironment["IPTV_REMOTE_RULES"] = """
        {"version":1,"id":"directory","name":"TV","rules":[
        {"field":"channelId","equals":"a","target":{"key":"a","name":"Sports","localizedNames":{"zh-Hans":"体育台"},"group":"Test"}},
        {"field":"channelId","equals":"b","target":{"key":"b","name":"Restricted","adult":true,"group":"Test"}}]}
        """
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)"]
        for initial in [true, false] {
            app.launch()
            focused(initial ? "体育台" : "Sports")
            XCTAssertEqual(app.buttons["Restricted"].exists, !initial)
            remote.press(.menu)
            focused("live.remote")
            openSettingsFromPlayback("通用设置")
            openDisplay(row: 2)
            focused("settings.channelNames")
            remote.press(.select)
            focused(initial ? "跟随系统" : "默认语言")
            remote.press(initial ? .down : .up)
            remote.press(.select)
            focused(initial ? "默认语言" : "跟随系统")
            remote.press(.menu)
            focused("settings.channelNames")
            remote.press(.down)
            focused("settings.visibility")
            remote.press(.select)
            focused(initial ? "隐藏成人频道" : "显示成人频道")
            remote.press(initial ? .down : .up)
            remote.press(.select)
            focused(initial ? "显示成人频道" : "隐藏成人频道")
            remote.press(.menu)
            focused("settings.visibility")
            app.terminate()
        }
        app.launch()
        focused("体育台")
        XCTAssertFalse(app.buttons["Restricted"].exists)
    }

    @MainActor
    private func checkMenuBounds(_ app: XCUIApplication, line: UInt = #line) {
        let menu = app.descendants(matching: .any)["channel.menu"]
        XCTAssertTrue(menu.waitForExistence(timeout: 4), line: line)
        let bounds = menu.frame
        print("Channel menu", bounds, "display", app.frame)
        XCTAssertGreaterThan(bounds.width, 0, line: line)
        XCTAssertLessThanOrEqual(bounds.width, app.frame.width / 2, line: line)
        for button in menu.buttons.allElementsBoundByIndex where button.isHittable {
            XCTAssertTrue(bounds.insetBy(dx: -2, dy: -2).contains(button.frame), button.label, line: line)
        }
    }

    @MainActor
    func testDirectoryExpansion() {
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = """
        #EXTM3U
        #EXTINF:-1 tvg-id="a" group-title="News",Alpha
        http://127.0.0.1:1/alpha.m3u8
        #EXTINF:-1 tvg-id="b" group-title="News",Beta
        http://127.0.0.1:1/beta.m3u8
        """
        app.launchEnvironment["IPTV_REMOTE_RULES"] = """
        {"version":1,"id":"directory","name":"TV","rules":[
        {"field":"channelId","equals":"a","target":{"key":"a","name":"Alpha","region":"East","group":"News"}},
        {"field":"channelId","equals":"b","target":{"key":"b","name":"Beta","region":"West","group":"News"}}]}
        """
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)"]
        app.launch()
        focused("Alpha")
        checkMenuBounds(app)
        remote.press(.left)
        focused("News")
        remote.press(.left)
        focused("East")
        checkMenuBounds(app)
        remote.press(.down)
        focused("West")
        XCTAssertTrue(app.buttons["Beta"].exists)
        remote.press(.menu)
        focused("News")
        XCTAssertFalse(app.buttons["West"].exists)
        remote.press(.right)
        focused("Beta")
        remote.press(.menu)
        focused("live.remote")
        remote.press(.left)
        focused("Beta")
    }

    @MainActor
    func testDirectoryReopensOnPlayingChannel() {
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        let stations = (1...16).map { String(format: "Station %02d", $0) }
        let entries = stations.enumerated().map { index, name in
            "#EXTINF:-1 tvg-id=\"station\(index)\" group-title=\"News\",\(name)\n"
                + "http://127.0.0.1:1/station\(index).m3u8"
        }
        let cinema = "#EXTINF:-1 tvg-id=\"cinema\",Cinema\nhttp://127.0.0.1:1/cinema.m3u8"
        let rules = stations.enumerated().map { index, name in
            """
            {"field":"channelId","equals":"station\(index)","target":{"key":"station\(index)","name":"\(name)","region":"East","group":"News"}}
            """
        }
        let cinemaRule = """
        {"field":"channelId","equals":"cinema","target":{"key":"cinema","name":"Cinema","region":"East","group":"Films"}}
        """
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = (["#EXTM3U", cinema] + entries).joined(separator: "\n")
        app.launchEnvironment["IPTV_REMOTE_RULES"] = """
        {"version":1,"id":"directory","name":"TV","rules":[\(([cinemaRule] + rules).joined(separator: ","))]}
        """
        app.launchArguments = ["-AppleLanguages", "(en)", "-compactChannels", "YES"]
        app.launch()

        focused("Cinema")
        remote.press(.left)
        focused("Films")
        remote.press(.down)
        focused("News")
        remote.press(.right)
        remote.press(.up)
        focused(stations[0])
        for _ in stations.dropFirst() { remote.press(.down) }
        focused(stations[15])
        remote.press(.select)
        focused(stations[15])
        remote.press(.up)
        focused(stations[14])
        remote.press(.select)
        focused(stations[14])
        XCTAssertTrue(app.buttons[stations[14]].wait(for: \.isSelected, toEqual: true, timeout: 4))
        remote.press(.down)
        focused(stations[15])
        remote.press(.select)
        focused(stations[15])
        remote.press(.menu)
        focused("live.remote")
        remote.press(.left)
        focused(stations[15])
        remote.press(.up)
        focused(stations[14])
        remote.press(.left)
        focused("News")
        remote.press(.up)
        focused("Films")
        remote.press(.right)
        focused("Cinema")
        remote.press(.menu)
        focused("live.remote")
        remote.press(.left)
        focused(stations[15])
    }

    @MainActor
    func testLongDirectoryLabels() {
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = """
        #EXTM3U
        #EXTINF:-1 tvg-id="a",Alpha
        http://127.0.0.1:1/alpha.m3u8
        #EXTINF:-1 tvg-id="b",Beta
        http://127.0.0.1:1/beta.m3u8
        #EXTINF:-1 tvg-id="c",Stream
        http://127.0.0.1:1/c.m3u8
        """
        app.launchEnvironment["IPTV_REMOTE_RULES"] = """
        {"version":1,"id":"directory","name":"TV","rules":[
        {"field":"channelId","equals":"a","target":{"key":"a","name":"International Sports Network HD","region":"North East","group":"Sports Network"}},
        {"field":"channelId","equals":"b","target":{"key":"b","name":"国际体育赛事高清直播频道","region":"North East","group":"Sports Network"}},
        {"field":"channelId","equals":"c","target":{"key":"c","name":"Stream","region":"West","group":"Web","nonRegular":true}}]}
        """
        for (language,compact,source) in [("en","YES","Original Sources"),("de","NO","Originalquellen"),("zh-Hans","YES","原始来源")] {
            app.launchArguments = ["-AppleLanguages", "(\(language))", "-compactChannels", compact]
            app.launch()
            focused("International Sports Network HD")
            XCTAssertTrue(app.buttons[source].isHittable)
            checkMenuBounds(app)
            remote.press(.down)
            focused("国际体育赛事高清直播频道")
            remote.press(.left)
            focused("Sports Network")
            remote.press(.menu)
            focused("live.remote")
            app.terminate()
        }
    }

    @MainActor
    func testDirectoryModeFocus() {
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = """
        #EXTM3U
        #EXTINF:-1 tvg-id="local",Local
        http://127.0.0.1:1/local.m3u8
        #EXTINF:-1 tvg-id="regional",Regional
        http://127.0.0.1:1/regional.m3u8
        #EXTINF:-1 tvg-id="regional2",Regional Two
        http://127.0.0.1:1/regional2.m3u8
        #EXTINF:-1 tvg-id="web",Web
        http://127.0.0.1:1/web.m3u8
        #EXTINF:-1 tvg-id="web2",Web Two
        http://127.0.0.1:1/web2.m3u8
        """
        app.launchEnvironment["IPTV_REMOTE_RULES"] = """
        {"version":1,"id":"directory","name":"TV","rules":[
        {"field":"channelId","equals":"local","target":{"key":"local","name":"Local","region":"East","group":"News"}},
        {"field":"channelId","equals":"regional","target":{"key":"regional","name":"Regional","region":"West","group":"Arts"}},
        {"field":"channelId","equals":"regional2","target":{"key":"regional2","name":"Regional Two","region":"West","group":"Music"}},
        {"field":"channelId","equals":"web","target":{"key":"web","name":"Web","region":"East","group":"Online","nonRegular":true}},
        {"field":"channelId","equals":"web2","target":{"key":"web2","name":"Web Two","region":"West","group":"Digital","nonRegular":true}}]}
        """
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)", "-compactChannels", "NO"]
        app.launch()
        focused("Local")
        let original = app.staticTexts["channel.mode.RAW"]
        let standard = app.staticTexts["channel.mode.TV"]
        let streams = app.staticTexts["channel.mode.STREAM"]
        XCTAssertFalse(app.buttons["channel.mode.TV"].exists)
        func checkOrder(_ left: XCUIElement, _ middle: XCUIElement, _ right: XCUIElement,
                        line: UInt = #line) {
            let settled = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in
                right.exists && left.frame.maxX <= middle.frame.minX + 1
                    && middle.frame.maxX <= right.frame.minX + 1
            }, object: nil)
            XCTAssertEqual(XCTWaiter.wait(for: [settled], timeout: 10), .completed, line: line)
        }
        checkOrder(streams, original, standard)
        remote.press(.left)
        focused("News")
        remote.press(.left)
        focused("East")
        remote.press(.up)
        focused("East")
        remote.press(.down)
        focused("West")
        XCTAssertTrue(app.buttons["Arts"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["Regional"].waitForExistence(timeout: 5))
        remote.press(.left)
        checkOrder(standard, streams, original)
        focused("Remote")
        remote.press(.left)
        checkOrder(original, standard, streams)
        focused("East")
        remote.press(.down)
        focused("West")
        remote.press(.left)
        checkOrder(streams, original, standard)
        focused("West")
        remote.press(.right)
        focused("Arts")
        XCTAssertTrue(app.buttons["Regional"].waitForExistence(timeout: 5))
        remote.press(.down)
        focused("Music")
        XCTAssertTrue(app.buttons["Regional Two"].waitForExistence(timeout: 5))
        remote.press(.up)
        focused("Arts")
        XCTAssertTrue(app.buttons["Regional"].waitForExistence(timeout: 5))
    }

    @MainActor
    func testCuratedProgrammePoster() {
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        let stamp = DateFormatter()
        stamp.locale = Locale(identifier: "en_US_POSIX")
        stamp.timeZone = TimeZone(secondsFromGMT: 0)
        stamp.dateFormat = "yyyyMMddHHmmss"
        let start = stamp.string(from: Date.now.addingTimeInterval(-900))
        let change = stamp.string(from: Date.now.addingTimeInterval(900))
        let stop = stamp.string(from: Date.now.addingTimeInterval(3600))
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = """
        #EXTM3U
        #EXTINF:-1 tvg-id="a" group-title="News",CCTV2财经
        http://127.0.0.1:1/finance.m3u8
        """
        app.launchEnvironment["IPTV_REMOTE_GUIDE"] = """
        <tv><channel id="a"><display-name>CCTV2财经</display-name></channel>
        <programme channel="a" start="\(start) +0000" stop="\(change) +0000"><title>对话-2026-48</title></programme>
        <programme channel="a" start="\(change) +0000" stop="\(stop) +0000"><title>第一时间</title></programme></tv>
        """
        app.launchEnvironment["IPTV_REMOTE_SLOW_GUIDE"] = "1"
        app.launchArguments = ["-AppleLanguages", "(zh-Hant)", "-interfaceLanguage", "zh-Hant"]
        app.launch()
        focused("CCTV2财经")
        remote.press(.menu)
        focused("live.remote")
        remote.press(.right)
        let elements = app.descendants(matching: .any)
        XCTAssertTrue(elements["programme.loading"].waitForExistence(timeout: 4))
        XCTAssertFalse(elements["programme.empty"].exists)
        XCTAssertTrue(elements["programme.timeline"].wait(for: \.hasFocus, toEqual: true, timeout: 6))
        let poster = elements["programme.poster"]
        XCTAssertTrue(poster.waitForExistence(timeout: 3))
        XCTAssertTrue(poster.label.contains("对话-2026-48"), poster.label)
        XCTAssertTrue(poster.label.contains("財經長篇訪談"), poster.label)
        let frame = poster.frame
        XCTAssertEqual(frame.width, 640, accuracy: 1)
        XCTAssertEqual(frame.height, 360, accuracy: 1)
        remote.press(.down)
        XCTAssertTrue(poster.label.contains("第一时间"), poster.label)
        XCTAssertEqual(poster.frame, frame)
        remote.press(.menu)
        focused("live.remote")
    }

    @MainActor
    func testEmptyProgrammeCard() {
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = """
        #EXTM3U
        #EXTINF:-1 tvg-id="a",CCTV1
        http://127.0.0.1:1/one.m3u8
        """
        app.launchArguments = ["-AppleLanguages", "(zh-Hant)", "-interfaceLanguage", "zh-Hant"]
        app.launch()
        focused("CCTV1")
        remote.press(.menu)
        focused("live.remote")
        remote.press(.right)
        let notice = app.descendants(matching: .any)["programme.empty"]
        XCTAssertTrue(notice.wait(for: \.hasFocus, toEqual: true, timeout: 6))
        XCTAssertEqual(notice.label, "暫無精選節目")
        XCTAssertLessThan(notice.frame.width, 320)
        XCTAssertEqual(notice.frame.height, 80, accuracy: 1)
        remote.press(.select)
        XCTAssertTrue(notice.hasFocus)
        remote.press(.select, forDuration: 1)
        XCTAssertTrue(notice.hasFocus)
        remote.press(.right)
        XCTAssertTrue(notice.hasFocus)
        remote.press(.menu)
        focused("live.remote")
    }

    @MainActor
    func testTeamFilter() {
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        let stamp = DateFormatter()
        stamp.locale = Locale(identifier: "en_US_POSIX")
        stamp.timeZone = TimeZone(secondsFromGMT: 0)
        stamp.dateFormat = "yyyyMMddHHmmss"
        let start = stamp.string(from: Date.now.addingTimeInterval(-900))
        let stop = stamp.string(from: Date.now.addingTimeInterval(900))
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = """
        #EXTM3U
        #EXTINF:-1 tvg-id="a",CCTV5
        http://127.0.0.1:1/one.m3u8
        #EXTINF:-1 tvg-id="b" group-title="咪咕体育·光影",22:45蓝鲸VS红狐智能解说
        http://127.0.0.1:1/two.m3u8
        #EXTINF:-1 tvg-id="c" group-title="五大联赛·备用",英超-英超 蓝鲸 vs 红狐 - 原声4
        http://127.0.0.1:1/three.m3u8
        """
        // A recognised programme provides the normal timeline entry to the full guide.
        let next = stamp.string(from: Date.now.addingTimeInterval(3600))
        app.launchEnvironment["IPTV_REMOTE_PROGRAMME_RULES"] = """
        {"version":1,"kind":"programme","id":"local","name":"Test","contentVersion":"1",
         "categories":[{"id":"news","path":["News"]}],
         "rules":[{"id":"evening","name":"Evening News","category":"news","aliases":[],
         "fields":["title"],"mode":"exact","presentation":"programme"}]}
        """
        app.launchEnvironment["IPTV_REMOTE_GUIDE"] = """
        <tv><channel id="a"><display-name>CCTV5</display-name></channel>
        <programme channel="a" start="\(start) +0000" stop="\(stop) +0000"><title>蓝鲸 VS 红狐</title></programme>
        <programme channel="a" start="\(stop) +0000" stop="\(next) +0000"><title>Evening News</title></programme></tv>
        """
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)", "-interfaceLanguage", "zh-Hans",
                               "-guide.sports.teams", "蓝鲸"]
        app.launch()
        focused("CCTV5")
        remote.press(.menu)
        focused("live.remote")
        remote.press(.right)
        let timeline = app.descendants(matching: .any)["programme.timeline"]
        XCTAssertTrue(timeline.wait(for: \.hasFocus, toEqual: true, timeout: 6))
        remote.press(.right)
        let button = app.buttons["sports.filter"]
        func openEditor() {
            // Navigate from the programme list to the filter in the header.
            for _ in 0..<5 where !button.hasFocus { remote.press(.up) }
            for _ in 0..<3 where !button.hasFocus {
                remote.press(.right)
                if !button.hasFocus { remote.press(.up) }
            }
            for _ in 0..<3 where !button.hasFocus { remote.press(.left) }
            XCTAssertTrue(button.hasFocus, app.debugDescription)
            remote.press(.select)
        }
        XCTAssertTrue(button.waitForExistence(timeout: 6))
        openEditor()
        let apply = app.buttons["sports.apply"]
        XCTAssertTrue(apply.waitForExistence(timeout: 4))
        for _ in 0..<2 where !apply.hasFocus { remote.press(.down) }
        XCTAssertTrue(apply.hasFocus)
        remote.press(.select)
        let matches = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'sports.channel.'"))
        XCTAssertTrue(matches.firstMatch.waitForExistence(timeout: 6))
        XCTAssertEqual(matches.count, 2)
        let rows = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'airing.'"))
        XCTAssertEqual(rows.count, 1)
        remote.press(.menu)
        XCTAssertTrue(app.buttons["live.remote"].waitForExistence(timeout: 5))
        XCTAssertFalse(button.exists)
        // Verify remote handling by immediately reopening the saved filter.
        remote.press(.right)
        XCTAssertTrue(button.waitForExistence(timeout: 4), app.debugDescription)
        XCTAssertTrue(matches.firstMatch.waitForExistence(timeout: 4))
        XCTAssertEqual(matches.count, 2)
        openEditor()
        XCTAssertTrue(app.textFields["sports.teams"].waitForExistence(timeout: 4))
        let off = app.buttons["sports.off"]
        XCTAssertTrue(off.waitForExistence(timeout: 4))
        for _ in 0..<4 where !off.hasFocus { remote.press(.down) }
        XCTAssertTrue(off.hasFocus)
        remote.press(.select)
        XCTAssertTrue(button.waitForExistence(timeout: 4))
        XCTAssertEqual(matches.count, 0)
    }

    @MainActor
    func testProgrammeLayers() {
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        let stamp = DateFormatter()
        stamp.locale = Locale(identifier: "en_US_POSIX")
        stamp.timeZone = TimeZone(secondsFromGMT: 0)
        stamp.dateFormat = "yyyyMMddHHmmss"
        let start = stamp.string(from: Date.now.addingTimeInterval(-900))
        let stop = stamp.string(from: Date.now.addingTimeInterval(1800))
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = """
        #EXTM3U
        #EXTINF:-1 tvg-id="a" group-title="News",Alpha
        http://127.0.0.1:1/alpha.m3u8
        """
        // The compact timeline requires recognition. Correct the initial match to a distinct target.
        app.launchEnvironment["IPTV_REMOTE_PROGRAMME_RULES"] = """
        {"version":1,"kind":"programme","id":"local","name":"Test","contentVersion":"1",
         "categories":[{"id":"news","path":["News"]}],
         "rules":[{"id":"initial","name":"Evening","category":"news","aliases":[],
         "fields":["title"],"mode":"exact","presentation":"programme"},
         {"id":"evening","name":"Evening News","category":"news","aliases":[],
         "fields":["title"],"mode":"exact","presentation":"programme"}]}
        """
        app.launchEnvironment["IPTV_REMOTE_GUIDE"] = """
        <tv><channel id="a"><display-name>Alpha</display-name></channel>
        <programme channel="a" start="\(start) +0000" stop="\(stop) +0000"><title>Evening</title></programme></tv>
        """
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)"]
        app.launch()
        focused("Alpha")
        remote.press(.menu)
        focused("live.remote")
        remote.press(.right)
        let timeline = app.descendants(matching: .any)["programme.timeline"]
        XCTAssertTrue(timeline.waitForExistence(timeout: 5))
        XCTAssertFalse(app.textFields.firstMatch.exists)
        remote.press(.left)
        XCTAssertTrue(app.descendants(matching: .any)["programme.candidates"].waitForExistence(timeout: 4))
        remote.press(.menu)
        XCTAssertTrue(timeline.wait(for: \.hasFocus, toEqual: true, timeout: 4))
        remote.press(.right)
        let row = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'airing.'")).firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        for _ in 0..<8 where !row.hasFocus { remote.press(.down) }
        XCTAssertTrue(row.wait(for: \.hasFocus, toEqual: true, timeout: 3))
        remote.press(.select)
        focused("Alpha")
        remote.press(.right)
        focused("纠正节目 · Alpha")
        remote.press(.select)
        XCTAssertTrue(app.staticTexts["纠正节目"].waitForExistence(timeout: 4))
        let target = app.buttons["Evening News · News"]
        XCTAssertTrue(target.waitForExistence(timeout: 4))
        for _ in 0..<4 where !target.hasFocus { remote.press(.down) }
        focused("Evening News · News")
        remote.press(.select)
        focused("Alpha")
        XCTAssertTrue(app.buttons["播出频次"].exists)
        remote.press(.menu)
        XCTAssertTrue(row.wait(for: \.hasFocus, toEqual: true, timeout: 4))
        remote.press(.select)
        focused("Alpha")
        remote.press(.select)
        focused("live.remote")
    }

    @MainActor
    func testSearchInput() {
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = """
        #EXTM3U
        #EXTINF:-1 tvg-id="a" group-title="News",Alpha
        http://127.0.0.1:1/alpha.m3u8
        #EXTINF:-1 tvg-id="b" group-title="News",Beta
        http://127.0.0.1:1/beta.m3u8
        """
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)"]
        app.launch()
        focused("Alpha")
        remote.press(.menu)
        focused("live.remote")
        remote.press(.select, forDuration: 0.8)
        let field = app.textFields.firstMatch
        XCTAssertTrue(field.waitForExistence(timeout: 4))
        if !field.hasFocus { remote.press(.down) }
        XCTAssertTrue(field.wait(for: \.hasFocus, toEqual: true, timeout: 3))
        remote.press(.select)
        app.typeText("Beta")
        let done = app.buttons.matching(NSPredicate(format: "label IN %@", ["完成", "Done"])).firstMatch
        XCTAssertTrue(done.waitForExistence(timeout: 3), app.debugDescription)
        for _ in 0..<5 where !done.hasFocus { remote.press(.down) }
        XCTAssertTrue(done.wait(for: \.hasFocus, toEqual: true, timeout: 3), app.debugDescription)
        remote.press(.select)
        XCTAssertTrue(app.buttons["Beta"].waitForExistence(timeout: 5), app.debugDescription)
        XCTAssertFalse(app.buttons["Alpha"].exists)
        for _ in 0..<3 where !app.buttons["Beta"].hasFocus { remote.press(.down) }
        focused("Beta")
        remote.press(.select)
        focused("live.remote")
        remote.press(.left)
        focused("Beta")
    }

    @MainActor
    func testGuideSourceFocusSurvivesEditing() throws {
        continueAfterFailure = false
        let queue = DispatchQueue(label: "Guide focus fixture")
        let listener = try NWListener(using: .tcp)
        defer { listener.cancel() }
        let ready = expectation(description: "Fixture listening")
        listener.stateUpdateHandler = { state in
            if case .ready = state { ready.fulfill() }
        }
        listener.newConnectionHandler = { connection in
            connection.start(queue: queue)
            connection.receive(minimumIncompleteLength: 1, maximumLength: 4096) { _, _, _, _ in
                connection.cancel()
            }
        }
        listener.start(queue: queue)
        wait(for: [ready], timeout: 5)
        let port = try XCTUnwrap(listener.port)
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = """
        #EXTM3U
        #EXTINF:-1 tvg-id="a",Alpha
        http://127.0.0.1:1/alpha.m3u8
        """
        app.launchEnvironment["IPTV_REMOTE_GUIDE"] = """
        <tv><channel id="a"><display-name>Alpha</display-name></channel>
        <programme channel="a" start="20261219160000 +0000" stop="20261219170000 +0000">
        <title>Guide fixture</title></programme></tv>
        """
        app.launchEnvironment["IPTV_REMOTE_GUIDE_FOCUS"] = "http://127.0.0.1:\(port.rawValue)"
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)"]
        app.launch()
        focused("Alpha")
        remote.press(.menu)
        focused("live.remote")
        openSettingsFromPlayback("通用设置")
        for _ in 0..<4 { remote.press(.down) }
        focused("节目")
        remote.press(.select)
        focused("节目来源")
        remote.press(.select)

        let attached = app.buttons["guide.tab.attached"]
        XCTAssertTrue(attached.waitForExistence(timeout: 5))
        for _ in 0..<3 where !attached.hasFocus { remote.press(.up) }
        if !attached.hasFocus { remote.press(.right) }
        focused("guide.tab.attached")
        remote.press(.select)

        let feed = app.buttons["guide.feed.1"]
        XCTAssertTrue(feed.waitForExistence(timeout: 8))
        for _ in 0..<5 where !feed.hasFocus { remote.press(.down) }
        focused("guide.feed.1")
        remote.press(.right)
        focused("guide.refresh.1")
        remote.press(.right)
        focused("guide.edit.1")
        remote.press(.right)
        focused("guide.toggle.1")
        remote.press(.select)
        XCTAssertTrue(app.buttons["guide.toggle.1"].wait(for: \.label, toEqual: "启用", timeout: 4))
        remote.press(.menu)
        focused("guide.feed.1")
        remote.press(.down)
        focused("guide.subscription.2")
        remote.press(.right)
        focused("guide.subscription.refresh.2")
        remote.press(.right)
        focused("guide.subscription.edit.2")
        remote.press(.menu)
        focused("guide.subscription.2")
        remote.press(.select)
        focused("guide.subscription.edit.2")
        remote.press(.select)
        XCTAssertTrue(app.staticTexts["编辑节目表"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.textFields["XMLTV 或 gzip 文件地址"].exists)
        remote.press(.menu)
        focused("guide.subscription.2")
        remote.press(.up)
        focused("guide.feed.1")
        remote.press(.select)
        focused("guide.edit.1")
        remote.press(.select)
        XCTAssertTrue(app.staticTexts["编辑节目表"].waitForExistence(timeout: 5))
        remote.press(.menu)
        focused("guide.feed.1")
    }

    @MainActor
    func testChannelGuideReturnPath() {
        continueAfterFailure = false
        let app = XCUIApplication()
        let remote = XCUIRemote.shared
        app.launchEnvironment["IPTV_REMOTE_FIXTURE"] = """
        #EXTM3U
        #EXTINF:-1 tvg-id="a" group-title="News",Alpha
        http://127.0.0.1:1/alpha.m3u8
        #EXTINF:-1 tvg-id="b" group-title="News",Beta
        http://127.0.0.1:1/beta.m3u8
        """
        let stamp = DateFormatter()
        stamp.locale = Locale(identifier: "en_US_POSIX")
        stamp.timeZone = TimeZone(secondsFromGMT: 0)
        stamp.dateFormat = "yyyyMMddHHmmss"
        let now = Date.now
        let spans = [-1200.0, -600, 600, 1800, 2700]
        let rows = ["Earlier", "Programme 1", "Programme 2", "Programme 3"].enumerated().map { index, title in
            let start = stamp.string(from: now.addingTimeInterval(spans[index]))
            let stop = stamp.string(from: now.addingTimeInterval(spans[index + 1]))
            return "<programme channel=\"b\" start=\"\(start) +0000\" stop=\"\(stop) +0000\"><title>\(title)</title></programme>"
        }
        app.launchEnvironment["IPTV_REMOTE_GUIDE"] = "<tv><channel id=\"b\"><display-name>Beta</display-name></channel>"
            + rows.joined() + "</tv>"
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)", "-manualSourceSelection", "YES",
                               "-manualEngineSelection", "YES", "-captions.feature.subtitles", "NO",
                               "-captions.feature.translation", "NO"]
        app.launch()
        focused("Alpha")
        remote.press(.select)
        remote.press(.menu)
        focused("live.remote")
        remote.press(.down)
        remote.press(.left)
        focused("Beta")
        remote.press(.menu)
        focused("live.remote")
        remote.press(.select)
        focusPlaybackSourceFromGuide()
        XCTAssertTrue(app.buttons["playback.guideSummary"].label.contains("Programme 1"))
        remote.press(.select)
        focused("自动优选")
        remote.press(.down)
        focused("playback.source.1")
        remote.press(.menu)
        focused("playback.sources")
        remote.press(.up)
        focused("playback.channelInfo")
        remote.press(.select)
        focused("收藏频道")
        remote.press(.menu)
        focused("playback.channelInfo")
        remote.press(.down)
        focused("playback.sources")
        remote.press(.right)
        focused("playback.engine")
        remote.press(.right)
        focused("playback.guideSummary")
        remote.press(.select)
        func airing(_ title: String) -> XCUIElement {
            app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH %@ AND label CONTAINS %@",
                                             "channelGuide.airing.", title)).firstMatch
        }
        let today = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH %@ AND label == %@",
                                                     "channelGuide.day.", "今天")).firstMatch
        let first = airing("Programme 1")
        let second = airing("Programme 2")
        XCTAssertTrue(today.waitForExistence(timeout: 5))
        XCTAssertTrue(today.hasFocus)
        XCTAssertTrue(first.waitForExistence(timeout: 5))
        XCTAssertLessThan(today.frame.maxY, first.frame.minY)
        remote.press(.down)
        let entered = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in first.hasFocus }, object: nil)
        wait(for: [entered], timeout: 3)
        let earlier = airing("Earlier")
        if earlier.exists {
            remote.press(.up)
            let previous = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in earlier.hasFocus }, object: nil)
            wait(for: [previous], timeout: 3)
        }
        remote.press(.up)
        let returned = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in today.hasFocus }, object: nil)
        wait(for: [returned], timeout: 3)
        XCTAssertFalse(app.buttons["playback.guideBinding"].exists)
        XCTAssertFalse(app.buttons["更新节目单"].exists)
        remote.press(.down)
        remote.press(.down)
        let moved = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in second.hasFocus }, object: nil)
        wait(for: [moved], timeout: 3)
        remote.press(.down)
        let last = airing("Programme 3")
        let reachedLast = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in last.hasFocus }, object: nil)
        wait(for: [reachedLast], timeout: 3)
        remote.press(.down)
        focused("playback.guideSummary")
        remote.press(.up)
        let reentered = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in last.hasFocus }, object: nil)
        wait(for: [reentered], timeout: 3)
        remote.press(.menu)
        focused("playback.guideSummary")
        remote.press(.up)
        focused("playback.settings")
        remote.press(.left)
        focused("playback.channelInfo")
        remote.press(.select)
        focused("收藏频道")
        remote.press(.down)
        focused("个人分组")
        remote.press(.down)
        focused("playback.guideBinding")
        remote.press(.select)
        XCTAssertTrue(app.staticTexts["节目表绑定"].waitForExistence(timeout: 4))
        remote.press(.menu)
        focused("playback.guideBinding")
        XCTAssertTrue(app.buttons["playback.guideSummary"].exists)
        remote.press(.menu)
        focused("playback.channelInfo")
        remote.press(.menu)
        focused("live.remote")
    }
    #endif

    func testRouting() {
        var press = SelectPress()
        press.begin(at: 2)
        XCTAssertEqual(press.end(at: 2.549), .status)
        press.begin(at: 3)
        press.begin(at: 3.5)
        XCTAssertEqual(press.end(at: 3.55), .search)
        XCTAssertNil(press.end(at: 4))
        press.begin(at: 5)
        press.cancel()
        XCTAssertNil(press.end(at: 6))

        var routes = LiveNavigation()
        routes.open(.status)
        routes.open(.channelGuide)
        routes.open(.guideBinding)
        routes.back()
        XCTAssertEqual(routes.panel, .channelGuide)
        routes.back()
        XCTAssertEqual(routes.returningFrom, .channelGuide)
        routes.open(.guideBinding)
        routes.back()
        XCTAssertEqual(routes.panel, .status)
        XCTAssertEqual(routes.returningFrom, .guideBinding)
        routes.open(.translationPicker)
        routes.open(.playbackTranslationSettings)
        routes.back()
        XCTAssertEqual(routes.panel, .translationPicker)
        XCTAssertEqual(routes.returningFrom, .playbackTranslationSettings)
        routes.back()
        XCTAssertEqual(routes.panel, .status)
        routes.live()
        routes.open(.settings)
        routes.open(.general)
        routes.open(.raw)
        routes.back()
        XCTAssertEqual(routes.panel, .general)
        XCTAssertEqual(routes.returningFrom, .raw)
        routes.back()
        routes.open(.search)
        routes.back()
        XCTAssertEqual(routes.panel, .settings)
        routes.live()
        routes.open(.search)
        routes.back()
        XCTAssertNil(routes.panel)
    }
}
