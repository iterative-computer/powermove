// Words that become others as the system has them do it: letter by letter,
// each blurred and rising out of the way of the next (`numericText`). AppKit
// has it only in SwiftUI, so this is one line of SwiftUI in an NSView;
// `rolling.rs` is the only one to call it.
import AppKit
import SwiftUI

@MainActor private final class Said: ObservableObject {
    @Published var text = ""
    @Published var picture: NSImage?
    /// The one it was drawn from.
    var from: NSImage?
    /// Which picture it is: another one takes its place, the same is only drawn anew.
    @Published var which = ""
    /// The share of a ring that is done, below zero while there is none.
    @Published var share = -1.0
    @Published var size = 13.0
    @Published var weight = NSFont.Weight.regular
    @Published var ink = NSColor.labelColor
    /// As quiet as the system's own buttons in a window that isn't in front.
    @Published var dims = false
    /// Every digit as wide as the others, for a count that goes on.
    @Published var even = false
    var led: Bool { picture != nil || share >= 0 }
}
private let ring = 16.0
private let gap = 2.5

/// SwiftUI draws a symbol by its name, as large as its own words: as a picture
/// it stays what it was made, at the scale the toolbar's own buttons have it.
private func asDrawn(_ picture: NSImage) -> NSImage {
    let large = NSImage.SymbolConfiguration(scale: .large)
    let symbol = picture.representations.contains { String(describing: type(of: $0)).contains("Symbol") }
    let picture = symbol ? picture.withSymbolConfiguration(picture.symbolConfiguration.applying(large)) ?? picture : picture
    let drawn = NSImage(size: picture.size, flipped: false) { picture.draw(in: $0); return true }
    drawn.isTemplate = picture.isTemplate
    return drawn
}
private struct Words: View {
    @ObservedObject var said: Said
    @Environment(\.appearsActive) private var front
    private var font: Font { .system(size: said.size, weight: Font.Weight(said.weight)) }
    var body: some View {
        HStack(spacing: gap) {
            if said.led {
                ZStack {
                    if said.share >= 0 {
                        ZStack {
                            Circle().stroke(lineWidth: 1.75).opacity(0.28)
                            Circle().trim(from: 0, to: said.share)
                                .stroke(style: StrokeStyle(lineWidth: 1.75, lineCap: .round))
                                .rotationEffect(.degrees(-90))
                        }
                        .frame(width: 12, height: 12).frame(width: ring, height: ring)
                        .transition(.blurReplace)
                    } else if let picture = said.picture {
                        Image(nsImage: picture).renderingMode(picture.isTemplate ? .template : .original)
                            .id(said.which).transition(.blurReplace)
                    }
                }
            }
            // Letters come out of a blank as out of others; out of nothing the line grows.
            Text(said.text.isEmpty ? "\u{a0}" : said.text)
                .font(said.even ? font.monospacedDigit() : font)
                .lineLimit(1).fixedSize()
                .contentTransition(.numericText())
        }
        .foregroundStyle(Color(nsColor: said.ink))
        .opacity(said.dims && !front ? 0.4 : 1)
        // Words wider than their line start with it too: without the 0 they stand in its middle, cut at both ends.
        .frame(minWidth: 0, maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
        .accessibilityHidden(true)
    }
}
extension Font.Weight {
    fileprivate init(_ weight: NSFont.Weight) {
        self = weight >= .semibold ? .semibold : weight >= .medium ? .medium : .regular
    }
}
private final class Rolling: NSHostingView<Words> {
    let said: Said
    init(_ said: Said) {
        self.said = said
        super.init(rootView: Words(said: said))
        sizingOptions = []
        safeAreaRegions = []
    }
    required init(rootView: Words) { fatalError() }
    required init?(coder: NSCoder) { fatalError() }
    /// What it stands on is pressed, never it.
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
}

@MainActor private func of(_ view: UnsafeRawPointer) -> Rolling { Unmanaged<Rolling>.fromOpaque(view).takeUnretainedValue() }

/// A new one, which the caller owns.
@_cdecl("pm_rolling_new") @MainActor public func pmRollingNew() -> UnsafeMutableRawPointer {
    Unmanaged.passRetained(Rolling(Said())).toOpaque()
}
@_cdecl("pm_rolling_look") @MainActor public func pmRollingLook(_ view: UnsafeRawPointer, _ size: Double, _ weight: Double, _ ink: UnsafeRawPointer, _ dims: Bool, _ even: Bool) {
    let said = of(view).said
    let (weight, ink) = (NSFont.Weight(weight), Unmanaged<NSColor>.fromOpaque(ink).takeUnretainedValue())
    if said.size != size { said.size = size }
    if said.weight != weight { said.weight = weight }
    if said.ink != ink { said.ink = ink }
    if said.dims != dims { said.dims = dims }
    if said.even != even { said.even = even }
}
/// `text`, led by `picture` (`which` names it) or a ring with `share` done;
/// how wide that stands. In no time at all where `seconds` is none.
@_cdecl("pm_rolling_say") @MainActor public func pmRollingSay(_ view: UnsafeRawPointer, _ text: UnsafePointer<CChar>, _ picture: UnsafeRawPointer?, _ which: UnsafePointer<CChar>, _ share: Double, _ seconds: Double) -> Double {
    let said = of(view).said
    let (text, which) = (String(cString: text), String(cString: which))
    let picture = picture.map { Unmanaged<NSImage>.fromOpaque($0).takeUnretainedValue() }
    var how = Transaction(animation: seconds > 0 ? .smooth(duration: seconds) : nil)
    how.disablesAnimations = seconds <= 0
    withTransaction(how) {
        if said.text != text { said.text = text }
        if said.from !== picture { (said.from, said.picture) = (picture, picture.map(asDrawn)) }
        if said.which != which { said.which = which }
        if said.share != share { said.share = share }
    }
    let system = said.even ? NSFont.monospacedDigitSystemFont(ofSize: said.size, weight: said.weight) : NSFont.systemFont(ofSize: said.size, weight: said.weight)
    let words = text.isEmpty ? 0 : (text as NSString).size(withAttributes: [.font: system]).width.rounded(.up)
    let lead = said.share >= 0 ? ring : said.picture?.size.width ?? 0
    return words + lead + (words > 0 && lead > 0 ? gap : 0)
}
