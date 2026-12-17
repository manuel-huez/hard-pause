import CoreText
import SwiftUI

enum PauseTheme {
    static let background = Color(red: 28 / 255, green: 29 / 255, blue: 41 / 255)
    static let ink = Color(red: 236 / 255, green: 239 / 255, blue: 246 / 255)
    static let muted = Color(red: 183 / 255, green: 195 / 255, blue: 216 / 255)
    static let coral = Color(red: 200 / 255, green: 216 / 255, blue: 242 / 255)
    static let surface = Color(red: 37 / 255, green: 40 / 255, blue: 55 / 255)
    static let stroke = Color(red: 73 / 255, green: 83 / 255, blue: 107 / 255)
}

/// Recursive's casual and slope axes are part of the selected Low Light design.
enum PauseFont {
    private static let registered: Void = {
        if let url = Bundle.main.url(forResource: "Recursive", withExtension: "ttf") {
            CTFontManagerRegisterFontsForURL(url as CFURL, .process, nil)
        }
    }()

    static func display(_ size: CGFloat) -> Font {
        make(size, weight: 350, slope: -7)
    }

    static func body(_ size: CGFloat = 16) -> Font {
        make(size, weight: 420)
    }

    static func mono(_ size: CGFloat) -> Font {
        make(size, weight: 350, mono: 0.5)
    }

    private static func make(
        _ size: CGFloat, weight: Double, slope: Double = 0, mono: Double = 0
    ) -> Font {
        _ = registered
        let axes: [NSNumber: NSNumber] = [
            0x4341_534C: 1,  // CASL
            0x4D4F_4E4F: NSNumber(value: mono),
            0x7767_6874: NSNumber(value: weight),
            0x736C_6E74: NSNumber(value: slope),
        ]
        let descriptor = CTFontDescriptorCreateWithAttributes(
            [
                kCTFontNameAttribute: "RecursiveSansCsl-Regular",
                kCTFontVariationAttribute: axes,
            ] as CFDictionary)
        let font = CTFontCreateWithFontDescriptor(descriptor, size, nil)
        return Font(font)
    }
}

struct PauseCard<Content: View>: View {
    @ViewBuilder var content: Content

    var body: some View {
        content
            .padding(20)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(PauseTheme.surface)
            .clipShape(RoundedRectangle(cornerRadius: 18, style: .continuous))
            .overlay {
                RoundedRectangle(cornerRadius: 18, style: .continuous)
                    .stroke(PauseTheme.stroke.opacity(0.55), lineWidth: 1)
            }
    }
}

struct PauseButtonStyle: ButtonStyle {
    var primary = false
    var compact = false
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(PauseFont.body(compact ? 12 : 13))
            .foregroundStyle(isEnabled ? (primary ? PauseTheme.background : PauseTheme.ink) : PauseTheme.muted)
            .padding(.horizontal, compact ? 11 : 13)
            .frame(height: compact ? 26 : 32)
            .background(
                (isEnabled && primary ? PauseTheme.coral : PauseTheme.stroke)
                    .opacity(configuration.isPressed ? 0.78 : 1),
                in: Capsule()
            )
            .opacity(isEnabled ? 1 : 0.68)
            .mascotHoverTarget()
    }
}

private struct MascotHoverActionKey: EnvironmentKey {
    static let defaultValue: (CGPoint?) -> Void = { _ in }
}

extension EnvironmentValues {
    var mascotHoverChanged: (CGPoint?) -> Void {
        get { self[MascotHoverActionKey.self] }
        set { self[MascotHoverActionKey.self] = newValue }
    }
}

private struct MascotHoverTarget: ViewModifier {
    @Environment(\.mascotHoverChanged) private var hoverChanged
    @Environment(\.isEnabled) private var isEnabled
    // Position changes during scrolling must not invalidate the control's view.
    private final class TrackingState {
        var frame = CGRect.zero
        var isHovering = false
    }
    @State private var tracking = TrackingState()

    func body(content: Content) -> some View {
        content
            .onGeometryChange(for: CGRect.self) {
                $0.frame(in: .global)
            } action: {
                tracking.frame = $0
            }
            .onContinuousHover { phase in
                switch phase {
                case .active(let point):
                    guard isEnabled else { return }
                    tracking.isHovering = true
                    hoverChanged(CGPoint(x: tracking.frame.minX + point.x, y: tracking.frame.minY + point.y))
                case .ended:
                    endHover()
                }
            }
            .onDisappear(perform: endHover)
            .onChange(of: isEnabled) { _, enabled in
                if !enabled { endHover() }
            }
    }

    private func endHover() {
        guard tracking.isHovering else { return }
        tracking.isHovering = false
        hoverChanged(nil)
    }

}

enum PauseSeedMood: String, Equatable {
    case calm
    case waiting
    case resting
}

struct MascotFirstFrame: View {
    let mood: PauseSeedMood
    private static let image: NSImage? = {
        guard let url = Bundle.main.url(forResource: "first-frame", withExtension: "svg") else {
            return nil
        }
        return NSImage(contentsOf: url)
    }()
    private static let awakeImage: NSImage? = {
        guard
            let url = Bundle.main.url(
                forResource: "first-frame-awake", withExtension: "svg", subdirectory: "mascot")
        else {
            return nil
        }
        return NSImage(contentsOf: url)
    }()
    private var firstImage: NSImage? { mood == .resting ? Self.awakeImage ?? Self.image : Self.image }

    var body: some View {
        if let image = firstImage {
            firstFrame(Image(nsImage: image))
        }
    }

    private func firstFrame(_ image: Image) -> some View {
        image
            .resizable()
            .scaledToFit()
            .accessibilityHidden(true)
    }
}

extension View {
    func mascotHoverTarget() -> some View { modifier(MascotHoverTarget()) }
}

struct ScreenTimeMessage<Actions: View>: View {
    let title: String
    let detail: String
    @ViewBuilder var actions: Actions

    var body: some View {
        VStack(spacing: 22) {
            MascotFirstFrame(mood: .calm)
                .frame(width: 132, height: 110)
            VStack(spacing: 10) {
                Text(title)
                    .font(PauseFont.display(26))
                    .foregroundStyle(PauseTheme.ink)
                    .accessibilityAddTraits(.isHeader)
                Text(detail)
                    .font(PauseFont.body(15))
                    .foregroundStyle(PauseTheme.muted)
            }
            .fixedSize(horizontal: false, vertical: true)
            HStack(spacing: 12) { actions }
        }
        .multilineTextAlignment(.center)
        .frame(maxWidth: 470)
        .padding(32)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(
            RadialGradient(
                colors: [PauseTheme.surface, PauseTheme.background], center: .top, startRadius: 0, endRadius: 400
            )
            .ignoresSafeArea()
        )
        .preferredColorScheme(.dark)
    }
}
