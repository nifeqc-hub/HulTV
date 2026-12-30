import AVFoundation
import SwiftUI
import UIKit
import TVEngineKit

struct PlayerSurface: UIViewRepresentable {
    let player: AVPlayer

    func makeUIView(context: Context) -> Surface {
        let view = Surface()
        view.playerLayer.videoGravity = .resizeAspect
        view.playerLayer.player = player
        return view
    }

    func updateUIView(_ view: Surface, context: Context) {
        if view.playerLayer.player !== player { view.playerLayer.player = player }
    }

    static func dismantleUIView(_ view: Surface, coordinator: ()) {
        view.playerLayer.player = nil
    }

    final class Surface: UIView {
        override class var layerClass: AnyClass { AVPlayerLayer.self }
        var playerLayer: AVPlayerLayer { layer as! AVPlayerLayer }
    }
}

// SwiftUI long-press gestures fire at the threshold. The remote commits on release.
struct LiveRemote: UIViewRepresentable {
    let active: Bool
    let open: (LivePanel) -> Void

    func makeUIView(context: Context) -> RemoteView {
        let view = RemoteView()
        view.open = open
        view.isUserInteractionEnabled = active
        view.isAccessibilityElement = true
        view.accessibilityTraits = .button
        view.accessibilityIdentifier = "live.remote"
        view.accessibilityLabel = String(localized: "Playback Status", bundle: InterfaceLanguage.bundle)
        view.accessibilityHint = String(localized: "Hold to search channels or programmes", bundle: InterfaceLanguage.bundle)
        return view
    }

    func updateUIView(_ view: RemoteView, context: Context) {
        let becameActive = active && !view.isUserInteractionEnabled
        view.open = open
        view.isUserInteractionEnabled = active
        if !active {
            view.press.cancel()
        } else if becameActive {
            view.requestFocus()
        }
    }

    final class RemoteView: UIView {
        var open: ((LivePanel) -> Void)?
        var press = SelectPress()
        override var canBecomeFocused: Bool { isUserInteractionEnabled }

        func requestFocus() {
            guard window != nil, isUserInteractionEnabled, !isFocused else { return }
            UIFocusSystem.focusSystem(for: self)?.requestFocusUpdate(to: self)
        }

        override func didMoveToWindow() {
            super.didMoveToWindow()
            requestFocus()
        }

        override func accessibilityActivate() -> Bool {
            guard isUserInteractionEnabled else { return false }
            open?(.status)
            return true
        }

        override func didUpdateFocus(in context: UIFocusUpdateContext, with coordinator: UIFocusAnimationCoordinator) {
            super.didUpdateFocus(in: context, with: coordinator)
            if context.nextFocusedView !== self { press.cancel() }
        }

        override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
            guard let select = presses.first(where: { $0.type == .select }) else {
                return super.pressesBegan(presses, with: event)
            }
            press.begin(at: select.timestamp)
        }

        override func pressesCancelled(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
            press.cancel()
            super.pressesCancelled(presses, with: event)
        }

        override func pressesEnded(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
            guard let select = presses.first(where: { $0.type == .select }) else {
                return super.pressesEnded(presses, with: event)
            }
            if let destination = press.end(at: select.timestamp) { open?(destination) }
        }
    }
}

// Observe inputs at the window so native focus navigation still owns each press.
struct PlaybackMenuInput: UIViewRepresentable {
    let onInput: () -> Void

    func makeUIView(context: Context) -> InputView {
        let view = InputView()
        view.onInput = onInput
        return view
    }

    func updateUIView(_ view: InputView, context: Context) {
        view.onInput = onInput
    }

    static func dismantleUIView(_ view: InputView, coordinator: ()) {
        view.detach()
    }

    final class InputView: UIView, UIGestureRecognizerDelegate {
        var onInput: (() -> Void)?
        private let observer = UITapGestureRecognizer()

        override func didMoveToWindow() {
            super.didMoveToWindow()
            detach()
            guard let window else { return }
            observer.delegate = self
            let presses: [UIPress.PressType] = [.upArrow, .downArrow, .leftArrow, .rightArrow, .select, .menu, .playPause]
            observer.allowedPressTypes = presses.map { NSNumber(value: $0.rawValue) }
            window.addGestureRecognizer(observer)
        }

        func detach() {
            observer.view?.removeGestureRecognizer(observer)
        }

        func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldReceive press: UIPress) -> Bool {
            onInput?()
            return false
        }

        func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
            onInput?()
            return false
        }
    }
}

struct EngineSurface: UIViewRepresentable {
    let media: MediaAdapter
    func makeUIView(context: Context) -> UIView { media.enginePlayer.renderingView }
    func updateUIView(_ view: UIView, context: Context) {}
}
