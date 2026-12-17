import AppKit
import SwiftUI

struct CaretTrackingTextField: View {
    let placeholder: String
    @Binding var text: String
    let accessibilityLabel: String
    let onSubmit: () -> Void
    let onCaretChange: (CGPoint?) -> Void
    @FocusState private var isFocused: Bool

    init(
        _ placeholder: String, text: Binding<String>, accessibilityLabel: String = "Website domain",
        onSubmit: @escaping () -> Void,
        onCaretChange: @escaping (CGPoint?) -> Void
    ) {
        self.placeholder = placeholder
        _text = text
        self.accessibilityLabel = accessibilityLabel
        self.onSubmit = onSubmit
        self.onCaretChange = onCaretChange
    }

    var body: some View {
        TextField(placeholder, text: $text)
            .textFieldStyle(.roundedBorder)
            .accessibilityLabel(accessibilityLabel)
            .focused($isFocused)
            .onSubmit(onSubmit)
            .background(CaretObserver(isFocused: isFocused, onChange: onCaretChange))
    }
}

/// Observes the field editor without changing its text, selection, or delegate.
private struct CaretObserver: NSViewRepresentable {
    let isFocused: Bool
    let onChange: (CGPoint?) -> Void

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeNSView(context: Context) -> NSView {
        let view = NSView()
        context.coordinator.view = view
        context.coordinator.observer = NotificationCenter.default.addObserver(
            forName: NSTextView.didChangeSelectionNotification, object: nil, queue: .main
        ) { [weak coordinator = context.coordinator] notification in
            MainActor.assumeIsolated {
                guard let editor = notification.object as? NSTextView,
                    editor.window === coordinator?.view?.window
                else { return }
                coordinator?.scheduleUpdate()
            }
        }
        return view
    }

    func updateNSView(_ view: NSView, context: Context) {
        context.coordinator.isFocused = isFocused
        context.coordinator.onChange = onChange
        context.coordinator.scheduleUpdate()
    }

    static func dismantleNSView(_ view: NSView, coordinator: Coordinator) {
        if let observer = coordinator.observer { NotificationCenter.default.removeObserver(observer) }
        coordinator.view = nil
        coordinator.isFocused = false
        coordinator.onChange = nil
    }

    @MainActor final class Coordinator {
        weak var view: NSView?
        var observer: NSObjectProtocol?
        var isFocused = false
        var onChange: ((CGPoint?) -> Void)?
        private var pending = false
        private var lastPosition: CGPoint?

        func scheduleUpdate() {
            guard !pending else { return }
            pending = true
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.pending = false
                let position = self.caretPosition()
                guard position != self.lastPosition else { return }
                self.lastPosition = position
                self.onChange?(position)
            }
        }

        private func caretPosition() -> CGPoint? {
            guard isFocused, let window = view?.window,
                let editor = window.firstResponder as? NSTextView, editor.isFieldEditor
            else { return nil }
            let selection = editor.selectedRange()
            guard selection.location != NSNotFound else { return nil }
            let location = min(NSMaxRange(selection), (editor.string as NSString).length)
            let rect = editor.firstRect(forCharacterRange: NSRange(location: location, length: 0), actualRange: nil)
            let hostWindow = window.sheetParent ?? window
            guard let content = hostWindow.contentView else { return nil }
            let point = hostWindow.convertPoint(fromScreen: CGPoint(x: rect.midX, y: rect.midY))
            return content.convert(point, from: nil)
        }
    }
}

struct MascotFrameKey: PreferenceKey {
    static let defaultValue: CGRect = .zero
    static func reduce(value: inout CGRect, nextValue: () -> CGRect) { value = nextValue() }
}

func mascotAttention(caret: CGPoint?, frame: CGRect) -> CGPoint? {
    guard let caret, !frame.isEmpty else { return nil }
    // atan preserves small caret movements even when the field is far below the face.
    return CGPoint(
        x: atan((caret.x - frame.midX) / 170) / (.pi / 2),
        y: atan((caret.y - frame.midY) / 220) / (.pi / 2)
    )
}
