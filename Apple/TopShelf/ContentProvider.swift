import TVServices
import Foundation
import OSLog

final class ContentProvider: TVTopShelfContentProvider {
    private let logger = Logger(subsystem: "local.beck.iptvrebuild.recent", category: "TopShelf")
    override func loadTopShelfContent(completionHandler: @escaping ((any TVTopShelfContent)?) -> Void) {
        completionHandler(content())
    }

    private func content() -> (any TVTopShelfContent)? {
        guard let folder = ShelfCard.folder else {
            logger.notice("load skipped: shared container unavailable")
            return nil
        }
        let items = ShelfCard.read(at: folder).compactMap { card -> TVTopShelfSectionedItem? in
            guard card.verifiedNonAdult == true, let image = card.image(in: folder) else { return nil }
            let item = TVTopShelfSectionedItem(identifier: card.key.uuidString)
            item.title = card.title
            item.imageShape = .hdtv
            item.setImageURL(image, for: .screenScale1x)
            item.setImageURL(image, for: .screenScale2x)
            item.displayAction = TVTopShelfAction(url: card.action)
            item.playAction = TVTopShelfAction(url: card.action)
            return item
        }
        logger.info("load returning \(items.count, privacy: .public) cards")
        guard !items.isEmpty else { return nil }
        let section = TVTopShelfItemCollection(items: items)
        section.title = String(localized: "Recently Watched")
        return TVTopShelfSectionedContent(sections: [section])
    }
}
