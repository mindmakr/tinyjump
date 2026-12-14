import UIKit

/// Turns UIKit control events into runtime UI events for one node.
final class EventTarget: NSObject, UITextFieldDelegate, UIScrollViewDelegate, UIGestureRecognizerDelegate {
    let fire: (String, Any) -> Void
    var onScroll: ((UIScrollView) -> Void)?

    init(fire: @escaping (String, Any) -> Void) {
        self.fire = fire
    }

    @objc func press() { fire("onPress", NSNull()) }
    @objc func tap() { fire("onPress", NSNull()) }
    @objc func changed(_ sender: UITextField) { fire("onChange", sender.text ?? "") }
    @objc func toggled(_ sender: UISwitch) { fire("onChange", sender.isOn) }
    @objc func picked(_ sender: UIDatePicker) { fire("onChange", Times.picked(sender)) }

    func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
        var v = touch.view
        while let cur = v, cur !== gestureRecognizer.view {
            if cur is UIControl || cur is ToggleView || cur is TabsView || (cur as? PressableBoxView)?.isPressable == true { return false }
            if cur.gestureRecognizers?.contains(where: { $0 is UITapGestureRecognizer && $0.isEnabled }) == true { return false }
            v = cur.superview
        }
        return true
    }

    func textFieldShouldReturn(_ textField: UITextField) -> Bool {
        fire("onSubmit", textField.text ?? "")
        return true
    }

    func scrollViewDidScroll(_ scrollView: UIScrollView) {
        onScroll?(scrollView)
    }
}

/// A native segmented tab bar (`<Tabs>`), sized to at least 44pt tall for touch targets.
final class TabsView: UIView {
    private let control = UISegmentedControl()
    private var values: [String] = []
    var onSelect: ((String) -> Void)?

    override init(frame: CGRect) {
        super.init(frame: frame)
        control.addTarget(self, action: #selector(changed), for: .valueChanged)
        addSubview(control)
    }

    required init?(coder: NSCoder) {
        fatalError("not used from storyboards")
    }

    func setItems(_ items: [Any], selected: String?) {
        control.removeAllSegments()
        values = []
        for (i, raw) in items.enumerated() {
            let val: String
            let label: String
            if let dict = raw as? [String: Any] {
                let rawVal = dict["value"].flatMap { $0 is NSNull ? nil : "\($0)" }
                let rawLbl = dict["label"].flatMap { $0 is NSNull ? nil : "\($0)" }
                val = rawVal ?? rawLbl ?? ""
                label = rawLbl ?? val
            } else if raw is NSNull {
                val = ""
                label = ""
            } else {
                val = "\(raw)"
                label = val
            }
            values.append(val)
            control.insertSegment(withTitle: label, at: i, animated: false)
        }
        setSelected(selected)
    }

    func setSelected(_ selected: String?) {
        if let s = selected, let idx = values.firstIndex(of: s) {
            control.selectedSegmentIndex = idx
        } else {
            control.selectedSegmentIndex = UISegmentedControl.noSegment
        }
    }

    func setMutedColor(_ color: UIColor?) {
        let attrs: [NSAttributedString.Key: Any] = color.map { [.foregroundColor: $0] } ?? [:]
        control.setTitleTextAttributes(attrs, for: .normal)
    }

    @objc private func changed() {
        let idx = control.selectedSegmentIndex
        if idx >= 0 && idx < values.count {
            onSelect?(values[idx])
        }
    }

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        let s = control.sizeThatFits(size)
        return CGSize(width: max(44, s.width), height: max(44, s.height))
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        control.frame = bounds
    }
}

/// A vector icon backed by iOS 13+ SF Symbols (`<Icon>`).
final class IconView: UIImageView {
    private static let symbols: [String: String] = [
        "check": "checkmark",
        "plus": "plus",
        "close": "xmark",
        "search": "magnifyingglass",
        "home": "house",
        "user": "person",
        "settings": "gear",
        "back": "chevron.left",
        "next": "chevron.right",
        "edit": "pencil",
        "trash": "trash",
        "calendar": "calendar",
        "clock": "clock",
        "bell": "bell",
        "mail": "envelope",
        "star": "star",
        "heart": "heart",
        "info": "info.circle",
        "warning": "exclamationmark.triangle",
        "lock": "lock",
        "menu": "line.horizontal.3",
        "share": "square.and.arrow.up",
        "refresh": "arrow.clockwise",
        "download": "arrow.down.circle",
    ]

    var iconSize: CGFloat = 20

    override init(frame: CGRect) {
        super.init(frame: frame)
        contentMode = .scaleAspectFit
        tintColor = .label
    }

    required init?(coder: NSCoder) {
        fatalError("not used from storyboards")
    }

    func setIcon(_ name: String) {
        let sym = IconView.symbols[name] ?? "circle"
        image = UIImage(systemName: sym)
    }

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        CGSize(width: iconSize, height: iconSize)
    }
}

/// The app's root: reports size changes so the core can lay the screen out again.
final class RootView: UIView {
    var onResize: (() -> Void)?
    private var last = CGSize.zero

    override func layoutSubviews() {
        super.layoutSubviews()
        if bounds.size != last {
            last = bounds.size
            onResize?()
        }
    }

    override func traitCollectionDidChange(_ previousTraitCollection: UITraitCollection?) {
        super.traitCollectionDidChange(previousTraitCollection)
        if traitCollection.hasDifferentColorAppearance(comparedTo: previousTraitCollection)
            || traitCollection.preferredContentSizeCategory != previousTraitCollection?.preferredContentSizeCategory {
            onResize?()
        }
    }
}

/// A label that draws its own padding (leaf padding is part of a leaf's measured size).
final class PaddedLabel: UILabel {
    var insets = UIEdgeInsets.zero

    override func drawText(in rect: CGRect) {
        super.drawText(in: rect.inset(by: insets))
    }

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        let inner = CGSize(width: max(0, size.width - insets.left - insets.right), height: max(0, size.height - insets.top - insets.bottom))
        let s = super.sizeThatFits(inner)
        return CGSize(width: s.width + insets.left + insets.right, height: s.height + insets.top + insets.bottom)
    }
}

/// Accessibility proxy element for a pressable container that also holds interactive child controls.
final class PressableContainerElement: UIAccessibilityElement {
    var onActivate: (() -> Bool)?
    override func accessibilityActivate() -> Bool {
        onActivate?() ?? false
    }
}

/// Container view for Column and Row supporting tap gestures, VoiceOver elements alongside inner controls, and press feedback.
final class PressableBoxView: UIView {
    var isPressable = false
    var isDisabled = false
    var rowLabel: String?
    var baseOpacity: CGFloat = 1.0
    var onPress: (() -> Void)?
    private var rowA11yElement: PressableContainerElement?

    override func layoutSubviews() {
        super.layoutSubviews()
        rowA11yElement?.accessibilityFrameInContainerSpace = bounds
    }

    func syncAccessibility() {
        guard isPressable else {
            isAccessibilityElement = false
            accessibilityElements = nil
            rowA11yElement = nil
            return
        }
        var interactive: [UIView] = []
        var texts: [String] = []
        func collect(_ v: UIView) {
            for sub in v.subviews {
                if sub is UIControl || sub is ToggleView || sub is TabsView || (sub as? PressableBoxView)?.isPressable == true {
                    interactive.append(sub)
                } else {
                    if let lbl = sub as? UILabel, let t = lbl.text, !t.isEmpty {
                        texts.append(t)
                    } else if let a11y = sub.accessibilityLabel, !a11y.isEmpty {
                        texts.append(a11y)
                    }
                    collect(sub)
                }
            }
        }
        collect(self)
        let label = rowLabel ?? (texts.isEmpty ? nil : texts.joined(separator: ", "))
        let traits: UIAccessibilityTraits = isDisabled ? [.button, .notEnabled] : [.button]
        if interactive.isEmpty {
            isAccessibilityElement = true
            accessibilityLabel = label
            accessibilityTraits = traits
            accessibilityElements = nil
            rowA11yElement = nil
        } else {
            isAccessibilityElement = false
            let el = rowA11yElement ?? PressableContainerElement(accessibilityContainer: self)
            el.accessibilityLabel = label
            el.accessibilityTraits = traits
            el.accessibilityFrameInContainerSpace = bounds
            el.onActivate = { [weak self] in
                guard let s = self, s.isPressable, !s.isDisabled else { return false }
                s.onPress?()
                return true
            }
            rowA11yElement = el
            var list: [Any] = [el]
            list.append(contentsOf: interactive)
            accessibilityElements = list
        }
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        super.touchesBegan(touches, with: event)
        if isPressable && !isDisabled && !UIAccessibility.isReduceMotionEnabled {
            alpha = baseOpacity * 0.72
        }
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        super.touchesEnded(touches, with: event)
        alpha = baseOpacity
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        super.touchesCancelled(touches, with: event)
        alpha = baseOpacity
    }
}

/// Transparent safe-area container inside an overlay that lets backdrop touches fall through to OverlayContainerView.
private final class OverlayContentView: UIView {
    override func hitTest(_ point: CGPoint, with event: UIEvent?) -> UIView? {
        let hit = super.hitTest(point, with: event)
        return hit === self ? nil : hit
    }
}

/// Pass-through window-sized host layer stacked above `root` for `<Overlay>` portals.
final class OverlayLayerView: UIView {
    weak var rootView: UIView?

    override func hitTest(_ point: CGPoint, with event: UIEvent?) -> UIView? {
        let hit = super.hitTest(point, with: event)
        return hit === self ? nil : hit
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let contentRect = rootView?.frame ?? bounds
        for sub in subviews {
            guard let ov = sub as? OverlayContainerView else { continue }
            ov.frame = bounds
            ov.contentBox.frame = contentRect
        }
    }
}

/// Full-window portal view for `<Overlay>`: backdrop spans safe areas, children live in safe-area `contentBox`.
final class OverlayContainerView: UIView, UIGestureRecognizerDelegate {
    let contentBox = OverlayContentView()
    var isModal = true {
        didSet { accessibilityViewIsModal = isModal }
    }
    var onBackdrop: (() -> Void)?
    var onEscape: (() -> Bool)?

    override init(frame: CGRect) {
        super.init(frame: frame)
        addSubview(contentBox)
        accessibilityViewIsModal = true
        let tap = UITapGestureRecognizer(target: self, action: #selector(handleBackdropTap))
        tap.delegate = self
        addGestureRecognizer(tap)
    }

    required init?(coder: NSCoder) {
        fatalError("not used from storyboards")
    }

    override var canBecomeFirstResponder: Bool { isModal }

    override var keyCommands: [UIKeyCommand]? {
        isModal ? [UIKeyCommand(input: UIKeyCommand.inputEscape, modifierFlags: [], action: #selector(handleEscapeKey))] : nil
    }

    @objc private func handleBackdropTap() {
        if isModal { onBackdrop?() }
    }

    @objc private func handleEscapeKey() {
        _ = onEscape?()
    }

    override func accessibilityPerformEscape() -> Bool {
        onEscape?() ?? false
    }

    func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
        isModal && touch.view === self
    }

    override func hitTest(_ point: CGPoint, with event: UIEvent?) -> UIView? {
        if !isModal {
            return contentBox.hitTest(convert(point, to: contentBox), with: event)
        }
        return super.hitTest(point, with: event)
    }
}

/// A switch with a label beside it, measured and laid out as one widget.
final class ToggleView: UIView {
    let toggle = UISwitch()
    let label = UILabel()
    private let spacing: CGFloat = 8

    override init(frame: CGRect) {
        super.init(frame: frame)
        label.numberOfLines = 0
        addSubview(toggle)
        addSubview(label)
    }

    required init?(coder: NSCoder) {
        fatalError("not used from storyboards")
    }

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        let sw = toggle.intrinsicContentSize
        let l = label.sizeThatFits(CGSize(width: max(0, size.width - sw.width - spacing), height: .greatestFiniteMagnitude))
        return CGSize(width: sw.width + spacing + l.width, height: max(sw.height, l.height))
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let sw = toggle.intrinsicContentSize
        let labelWidth = max(0, bounds.width - sw.width - spacing)
        // The switch sits at the start: the left, or the right in right-to-left layouts.
        let rtl = effectiveUserInterfaceLayoutDirection == .rightToLeft
        toggle.frame = CGRect(x: rtl ? bounds.width - sw.width : 0, y: (bounds.height - sw.height) / 2, width: sw.width, height: sw.height)
        label.frame = CGRect(x: rtl ? 0 : sw.width + spacing, y: 0, width: labelWidth, height: bounds.height)
    }
}

/// Applies view-tree patches to UIKit views and places them where the core's layout says
/// (crates/tj-core/src/ui/layout.rs). Mirrors the catalog in crates/tj-core/src/ui/catalog.rs.
final class Renderer {
    final class Node {
        let id: Int
        let kind: String
        let view: UIView
        /// Where children go; nil for leaf widgets.
        let container: UIView?
        var target: EventTarget?
        var tapRecognizer: UITapGestureRecognizer?
        var nativeComponent: NativeComponent?
        var lastScrollExtent: CGFloat = -1
        var children: [Node] = []
        weak var logicalParent: Node?
        var parentMuted: UIColor?
        var mutedColor: UIColor?
        var parentStyle: UIUserInterfaceStyle = .unspecified
        var themeStyle: UIUserInterfaceStyle = .unspecified
        var parentTint: UIColor?
        var themeTint: UIColor?
        var props: [String: Any] = [:]
        var events: [String] = []
        /// True while the renderer itself changes a control, so its events stay quiet.
        var quiet = false

        init(id: Int, kind: String, view: UIView, container: UIView?) {
            self.id = id
            self.kind = kind
            self.view = view
            self.container = container
        }
    }

    weak var tj: TinyJump?
    let root = RootView()
    private let overlayLayer = OverlayLayerView()
    private weak var hostView: UIView?
    private var bottomConstraint: NSLayoutConstraint?
    private var nodes: [Int: Node] = [:]
    private var modalStack: [Node] = []
    private var savedFocus: [Int: UIResponder] = [:]
    private var pendingEnters: [Node] = []
    private var booted = false
    var localeId: String = Locale.current.identifier.replacingOccurrences(of: "_", with: "-")

    func markBooted() {
        booted = true
    }

    func setLocale(_ tag: String) {
        let trimmed = tag.trimmingCharacters(in: .whitespacesAndNewlines)
        localeId = trimmed.isEmpty ? Locale.current.identifier.replacingOccurrences(of: "_", with: "-") : trimmed
        let rtl = Renderer.isRtlLocale(localeId)
        root.semanticContentAttribute = rtl ? .forceRightToLeft : .forceLeftToRight
        overlayLayer.semanticContentAttribute = root.semanticContentAttribute
        inheritDirection(root)
        inheritDirection(overlayLayer)
        for n in nodes.values {
            if n.kind == "Format" {
                (n.view as? UILabel)?.text = formatNumber(n.props)
                refreshAncestorAccessibility(from: n.view.superview)
            } else if n.kind == "Time" {
                (n.view as? UILabel)?.text = Times.show(n.props, locale: localeId)
                refreshAncestorAccessibility(from: n.view.superview)
            }
            if n.props["textAlign"] != nil || n.view is UITextField {
                realignText(n)
            }
        }
    }

    private static func isRtlLocale(_ tag: String) -> Bool {
        let lang = tag.lowercased().split { $0 == "-" || $0 == "_" }.first.map(String.init) ?? ""
        return ["ar", "he", "fa", "ur", "ps", "sd", "ug", "yi", "dv", "ku"].contains(lang)
    }

    private func formatNumber(_ props: [String: Any]) -> String {
        guard let num = props["value"] as? NSNumber, num.doubleValue.isFinite else { return "" }
        let rawLoc = (props["locale"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? localeId
        let tag = rawLoc.lowercased() == "pseudo" ? "en-US" : rawLoc
        let kind = props["kind"] as? String ?? "number"
        let nf = NumberFormatter()
        nf.locale = Locale(identifier: tag)
        switch kind {
        case "currency":
            nf.numberStyle = .currency
            nf.currencyCode = (props["currency"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? "USD"
        case "percent":
            nf.numberStyle = .percent
        default:
            nf.numberStyle = .decimal
        }
        if let dec = props["decimals"] as? NSNumber {
            let d = max(0, min(20, dec.intValue))
            nf.minimumFractionDigits = d
            nf.maximumFractionDigits = d
        }
        return nf.string(from: num) ?? "\(num)"
    }

    /// The root follows `host`'s direction: set `host.semanticContentAttribute` to
    /// `.forceRightToLeft` (or `.forceLeftToRight`) to override the app's language.
    init(host: UIView) {
        self.hostView = host
        root.semanticContentAttribute = host.semanticContentAttribute
        root.translatesAutoresizingMaskIntoConstraints = false
        host.addSubview(root)
        let safe = host.safeAreaLayoutGuide
        let bottom = root.bottomAnchor.constraint(equalTo: safe.bottomAnchor)
        bottomConstraint = bottom
        NSLayoutConstraint.activate([
            root.topAnchor.constraint(equalTo: safe.topAnchor),
            root.leadingAnchor.constraint(equalTo: safe.leadingAnchor),
            root.trailingAnchor.constraint(equalTo: safe.trailingAnchor),
            bottom,
        ])
        overlayLayer.rootView = root
        overlayLayer.semanticContentAttribute = root.semanticContentAttribute
        overlayLayer.translatesAutoresizingMaskIntoConstraints = false
        host.addSubview(overlayLayer)
        NSLayoutConstraint.activate([
            overlayLayer.topAnchor.constraint(equalTo: host.topAnchor),
            overlayLayer.bottomAnchor.constraint(equalTo: host.bottomAnchor),
            overlayLayer.leadingAnchor.constraint(equalTo: host.leadingAnchor),
            overlayLayer.trailingAnchor.constraint(equalTo: host.trailingAnchor),
        ])
        nodes[0] = Node(id: 0, kind: "Root", view: root, container: root)
    }

    func updateKeyboard(_ notification: Notification) {
        guard let host = hostView, let bottom = bottomConstraint else { return }
        if notification.name == UIResponder.keyboardWillHideNotification {
            bottom.constant = 0
        } else if let endFrame = notification.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect,
                  let win = host.window {
            let local = host.convert(endFrame, from: win.screen.coordinateSpace)
            let safeBottom = host.bounds.maxY - host.safeAreaInsets.bottom
            let overlap = local.maxY > safeBottom ? max(0, safeBottom - local.minY) : 0
            bottom.constant = -overlap
        }
        host.layoutIfNeeded()
    }

    /// Applies a patch; true if anything changed, so the screen needs a new layout.
    func apply(_ ops: [[String: Any]]) -> Bool {
        let animate = booted && !reducedMotion
        var exiting: [Node] = []
        var exitingSkip = Set<Int>()
        var prependedSkip = Set<Int>()
        var localEnters: [Node] = []
        if animate {
            var removedIds = Set<Int>()
            for op in ops where (op["op"] as? String) == "remove" {
                if let id = op["id"] as? Int { removedIds.insert(id) }
            }
            for op in ops {
                let kindOp = op["op"] as? String ?? ""
                if kindOp == "remove", let id = op["id"] as? Int, let n = nodes[id], n.kind == "Overlay",
                   let mode = n.props["enter"] as? String, ["fade", "rise", "sheet"].contains(mode) {
                    exiting.append(n)
                    collectSubtreeIds(n, removedIds: removedIds, out: &exitingSkip)
                } else if kindOp == "children", let id = op["id"] as? Int, let p = nodes[id], p.kind == "List", !p.children.isEmpty {
                    let ids = op["ids"] as? [Int] ?? []
                    if ids.count > p.children.count, let firstId = p.children.first?.id, let idx = ids.firstIndex(of: firstId) {
                        for cid in ids.prefix(idx) { prependedSkip.insert(cid) }
                    }
                }
            }
        }
        for op in ops {
            guard let id = op["id"] as? Int else { continue }
            switch op["op"] as? String ?? "" {
            case "create":
                let props = op["props"] as? [String: Any] ?? [:]
                let kind = op["kind"] as? String ?? ""
                let n = create(id: id, kind: kind, props: props)
                inheritDirection(n.view)
                n.events = op["events"] as? [String] ?? []
                nodes[id] = n
                setProps(n, props, isCreate: true)
                syncPressable(n)
                if kind == "Overlay" { syncOverlayModal(n) }
                if animate, ["Column", "Row", "Overlay"].contains(kind),
                   let mode = props["enter"] as? String, ["fade", "rise", "sheet"].contains(mode) {
                    localEnters.append(n)
                }
            case "update":
                guard let n = nodes[id] else { continue }
                let hasEvents = op["events"] != nil
                if let events = op["events"] as? [String] { n.events = events }
                let uProps = op["props"] as? [String: Any] ?? [:]
                setProps(n, uProps, isCreate: false)
                if hasEvents || uProps["disabled"] != nil || uProps["label"] != nil { syncPressable(n) }
                if n.kind == "Overlay" && uProps["modal"] != nil { syncOverlayModal(n) }
            case "children":
                guard let parent = nodes[id], let box = parent.container else { continue }
                let childNodes = (op["ids"] as? [Int] ?? []).compactMap { nodes[$0] }
                let views = childNodes.filter { $0.kind != "Overlay" }.map { $0.view }
                if parent.kind == "List", views.count < box.subviews.count { parent.lastScrollExtent = -1 }
                parent.children = childNodes
                for c in childNodes {
                    c.logicalParent = parent
                    if c.kind == "Overlay" {
                        if c.view.superview !== overlayLayer {
                            overlayLayer.addSubview(c.view)
                        }
                        syncOverlayModal(c)
                        if modalStack.last === c && findFirstResponder(in: c.view) == nil {
                            c.view.becomeFirstResponder()
                        }
                    }
                }
                for v in box.subviews where !views.contains(v) { v.removeFromSuperview() }
                for (i, v) in views.enumerated() where box.subviews.firstIndex(of: v) != i { box.insertSubview(v, at: i) }
                if parent.mutedColor != nil || parent.themeStyle != .unspecified || parent.themeTint != nil || childNodes.contains(where: { $0.parentMuted != nil || $0.parentStyle != .unspecified || $0.parentTint != nil }) {
                    for c in childNodes {
                        propagateMuted(c, inherited: parent.mutedColor, inheritedStyle: parent.themeStyle, inheritedTint: parent.themeTint)
                    }
                }
                refreshAncestorAccessibility(from: parent.view)
            case "remove":
                if let n = nodes.removeValue(forKey: id) {
                    if n.kind == "Overlay" {
                        let prev = savedFocus.removeValue(forKey: id)
                        modalStack.removeAll { $0 === n }
                        syncAccessibilityModal()
                        if let top = modalStack.last {
                            if let prev = prev, let w = prev as? UIView, w.isDescendant(of: top.view) {
                                prev.becomeFirstResponder()
                            } else {
                                top.view.becomeFirstResponder()
                            }
                        } else if let prev = prev {
                            prev.becomeFirstResponder()
                        }
                    }
                    n.nativeComponent?.destroy?(n.view)
                    if !exitingSkip.contains(id) { n.view.removeFromSuperview() }
                }
            default:
                break
            }
        }
        for n in localEnters where !prependedSkip.contains(n.id) {
            if let p = n.logicalParent, p.kind == "Overlay", (p.props["enter"] as? String) == "sheet" {
                continue
            }
            n.view.alpha = 0
            pendingEnters.append(n)
        }
        for ov in exiting {
            playOverlayExit(ov)
        }
        return !ops.isEmpty
    }

    private func collectSubtreeIds(_ n: Node, removedIds: Set<Int>, out: inout Set<Int>) {
        if removedIds.contains(n.id) { out.insert(n.id) }
        for c in n.children { collectSubtreeIds(c, removedIds: removedIds, out: &out) }
    }

    private func findFirstResponder(in view: UIView) -> UIResponder? {
        if view.isFirstResponder { return view }
        for sub in view.subviews {
            if let r = findFirstResponder(in: sub) { return r }
        }
        return nil
    }

    private func syncOverlayModal(_ n: Node) {
        guard let ov = n.view as? OverlayContainerView else { return }
        let modal = (n.props["modal"] as? Bool) ?? true
        ov.isModal = modal
        if modal {
            if !modalStack.contains(where: { $0 === n }) {
                if savedFocus[n.id] == nil, let cur = findFirstResponder(in: root) ?? modalStack.last.flatMap({ findFirstResponder(in: $0.view) }) {
                    savedFocus[n.id] = cur
                }
                modalStack.append(n)
            }
            if modalStack.last === n, ov.window != nil, findFirstResponder(in: ov) == nil {
                ov.becomeFirstResponder()
            }
        } else {
            ov.accessibilityElementsHidden = false
            modalStack.removeAll { $0 === n }
        }
        syncAccessibilityModal()
    }

    private func syncAccessibilityModal() {
        let top = modalStack.last
        root.accessibilityElementsHidden = top != nil
        for ov in modalStack {
            ov.view.accessibilityViewIsModal = (ov === top)
            ov.view.accessibilityElementsHidden = (ov !== top)
        }
    }

    private func playEnter(_ n: Node) {
        let mode = n.props["enter"] as? String ?? ""
        guard ["fade", "rise", "sheet"].contains(mode) else { return }
        let isSheet = mode == "sheet"
        let dur: TimeInterval = isSheet ? 0.28 : 0.20
        let targetAlpha = CGFloat(max(0, min(1, (n.props["opacity"] as? Double) ?? 1)))
        let sheetBox = (n.kind == "Overlay" && isSheet) ? (n.container?.subviews.isEmpty == false ? n.container : nil) : nil
        if let box = sheetBox {
            n.view.alpha = 0
            for child in box.subviews {
                let h = child.bounds.height > 0 ? child.bounds.height : 300
                child.transform = CGAffineTransform(translationX: 0, y: h)
            }
            UIView.animate(withDuration: dur, delay: 0, options: [.curveEaseOut, .allowUserInteraction]) {
                n.view.alpha = targetAlpha
                for child in box.subviews { child.transform = .identity }
            }
            return
        }
        n.view.alpha = 0
        if mode == "rise" || isSheet {
            n.view.transform = CGAffineTransform(translationX: 0, y: isSheet ? 24 : 12)
        }
        UIView.animate(withDuration: dur, delay: 0, options: [.curveEaseOut, .allowUserInteraction]) {
            n.view.alpha = targetAlpha
            n.view.transform = .identity
        }
    }

    private func playOverlayExit(_ ov: Node) {
        let mode = ov.props["enter"] as? String ?? "fade"
        let isSheet = mode == "sheet"
        let dur: TimeInterval = isSheet ? 0.22 : 0.16
        let sheetBox = isSheet ? (ov.container?.subviews.isEmpty == false ? ov.container : nil) : nil
        ov.view.isUserInteractionEnabled = false
        UIView.animate(withDuration: dur, delay: 0, options: [.curveEaseIn]) {
            ov.view.alpha = 0
            if let box = sheetBox {
                for child in box.subviews {
                    let h = child.bounds.height > 0 ? child.bounds.height : 300
                    child.transform = CGAffineTransform(translationX: 0, y: h)
                }
            } else if mode == "rise" || isSheet {
                ov.view.transform = CGAffineTransform(translationX: 0, y: isSheet ? 24 : 12)
            }
        } completion: { _ in
            ov.view.removeFromSuperview()
        }
    }

    /// Cleans up mounted custom native views when `TinyJump.stop()` is called.
    func destroy() {
        for n in nodes.values {
            n.nativeComponent?.destroy?(n.view)
        }
        nodes.removeAll()
    }

    /// Views take the root's direction, so text alignment and widget parts mirror with it.
    private func inheritDirection(_ view: UIView) {
        view.semanticContentAttribute = root.semanticContentAttribute
        view.subviews.forEach(inheritDirection)
    }

    /// Whether the screen reads right to left (the app's language, or the host's override).
    var rtl: Bool { root.effectiveUserInterfaceLayoutDirection == .rightToLeft }

    /// Places nodes at the frames the core computed (points, relative to their parent).
    func frames(_ list: [[String: Any]]) {
        for f in list {
            guard let id = f["id"] as? Int, let n = nodes[id] else { continue }
            let num = { (k: String) in CGFloat((f[k] as? Double) ?? 0) }
            if let ov = n.view as? OverlayContainerView {
                ov.frame = overlayLayer.bounds
                ov.contentBox.frame = root.frame
            } else {
                n.view.frame = CGRect(x: num("x"), y: num("y"), width: num("w"), height: num("h"))
            }
            if let content = f["content"] as? Double, let scroll = n.view as? UIScrollView, let box = n.container {
                let horiz = n.kind == "List" && ((n.props["horizontal"] as? Bool) ?? false)
                box.frame = horiz
                    ? CGRect(x: 0, y: 0, width: CGFloat(content), height: num("h"))
                    : CGRect(x: 0, y: 0, width: num("w"), height: CGFloat(content))
                scroll.contentSize = box.frame.size
            }
        }
        if !pendingEnters.isEmpty {
            let queued = pendingEnters
            pendingEnters.removeAll()
            for n in queued where nodes[n.id] === n {
                playEnter(n)
            }
        }
    }

    /// The natural size of a leaf in points, wrapping at `maxWidth`.
    func measure(node: Int, maxWidth: CGFloat?) -> CGSize {
        guard let view = nodes[node]?.view else { return .zero }
        let s = view.sizeThatFits(CGSize(width: maxWidth ?? .greatestFiniteMagnitude, height: .greatestFiniteMagnitude))
        let width = maxWidth.map { min(s.width, $0) } ?? s.width
        // Round up, with a point of slack: layout snaps to whole points, and text a fraction
        // too narrow would wrap its last word onto a line nobody sees.
        return CGSize(width: ceil(width) + 1, height: ceil(s.height))
    }

    /// The root's size in points, or nil before it has one.
    func viewportSize() -> CGSize? {
        root.bounds.width > 0 && root.bounds.height > 0 ? root.bounds.size : nil
    }

    var isDark: Bool { root.traitCollection.userInterfaceStyle == .dark }
    var reducedMotion: Bool { UIAccessibility.isReduceMotionEnabled }
    var textScale: Double { Double(UIFontMetrics.default.scaledValue(for: 16.0) / 16.0) }

    // ---------- widgets ----------

    private func create(id: Int, kind: String, props: [String: Any]) -> Node {
        switch kind {
        case "Column", "Row":
            let box = PressableBoxView()
            return Node(id: id, kind: kind, view: box, container: box)
        case "Theme":
            let box = UIView()
            return Node(id: id, kind: kind, view: box, container: box)
        case "Overlay":
            let ov = OverlayContainerView()
            let n = Node(id: id, kind: kind, view: ov, container: ov.contentBox)
            let t = target(for: n)
            ov.onBackdrop = { [weak t] in t?.fire("onClose", NSNull()) }
            ov.onEscape = { [weak self, weak t, weak n] in
                guard let self = self, let n = n, self.modalStack.last === n else { return false }
                t?.fire("onClose", NSNull())
                return true
            }
            return n
        case "Scroll":
            let scroll = UIScrollView()
            let content = UIView()
            scroll.addSubview(content)
            return Node(id: id, kind: kind, view: scroll, container: content)
        case "List":
            let scroll = UIScrollView()
            let content = UIView()
            scroll.addSubview(content)
            let n = Node(id: id, kind: kind, view: scroll, container: content)
            let t = target(for: n)
            t.onScroll = { [weak n, weak t] sv in
                guard let n = n, let t = t else { return }
                let horiz = (n.props["horizontal"] as? Bool) ?? false
                let extent = horiz ? sv.contentSize.width : sv.contentSize.height
                let viewSize = horiz ? sv.bounds.width : sv.bounds.height
                let offset = horiz ? sv.contentOffset.x : sv.contentOffset.y
                if extent < n.lastScrollExtent { n.lastScrollExtent = -1 }
                if extent > viewSize, extent - offset - viewSize <= 120, n.lastScrollExtent != extent {
                    n.lastScrollExtent = extent
                    t.fire("onEndReached", NSNull())
                }
            }
            scroll.delegate = t
            return n
        case "Tabs":
            let tabs = TabsView()
            let n = Node(id: id, kind: kind, view: tabs, container: nil)
            let t = target(for: n)
            tabs.onSelect = { [weak t] val in t?.fire("onChange", val) }
            return n
        case "Icon":
            return Node(id: id, kind: kind, view: IconView(frame: .zero), container: nil)
        case "Button":
            let b = UIButton(type: .system)
            let n = Node(id: id, kind: kind, view: b, container: nil)
            b.addTarget(target(for: n), action: #selector(EventTarget.press), for: .touchUpInside)
            return n
        case "Input":
            let f = UITextField()
            f.borderStyle = .roundedRect
            // Start where the layout starts (right in RTL), like Android and the web. `.natural`
            // would follow the typed text's script instead.
            f.textAlignment = rtl ? .right : .left
            let n = Node(id: id, kind: kind, view: f, container: nil)
            let t = target(for: n)
            f.addTarget(t, action: #selector(EventTarget.changed(_:)), for: .editingChanged)
            f.delegate = t
            return n
        case "Toggle":
            let v = ToggleView()
            let n = Node(id: id, kind: kind, view: v, container: nil)
            v.toggle.addTarget(target(for: n), action: #selector(EventTarget.toggled(_:)), for: .valueChanged)
            return n
        case "Image":
            let img = UIImageView()
            img.contentMode = .scaleAspectFit
            img.clipsToBounds = true
            return Node(id: id, kind: kind, view: img, container: nil)
        case "Text", "Time", "Format":
            let label = PaddedLabel()
            label.numberOfLines = 0
            label.textAlignment = .natural
            return Node(id: id, kind: kind, view: label, container: nil)
        case "Spacer":
            return Node(id: id, kind: kind, view: UIView(), container: nil)
        default:
            if let comp = TinyJump.nativeComponent(kind) {
                weak var holder: Node?
                let view = comp.create(props) { [weak self] event, value in
                    guard let self = self, let n = holder, !n.quiet, n.events.contains(event) else { return }
                    self.tj?.send(["type": "ui", "target": ["node": n.id], "event": event, "value": value ?? NSNull()])
                }
                let n = Node(id: id, kind: kind, view: view, container: comp.container?(view))
                n.nativeComponent = comp
                holder = n
                return n
            }
            let missing = PaddedLabel()
            missing.text = "<\(kind)>"
            return Node(id: id, kind: kind, view: missing, container: nil)
        }
    }

    private func target(for n: Node) -> EventTarget {
        let t = EventTarget { [weak self, weak n] event, value in
            guard let self = self, let n = n, !n.quiet, n.events.contains(event) else { return }
            // A number input's text is sent as its number (pickers send numbers already).
            var value = value
            if let s = value as? String, let type = n.props["type"] as? String, Times.typed(type) {
                value = Times.value(type, n.props["zone"] as? String, s)
            }
            self.tj?.send(["type": "ui", "target": ["node": n.id], "event": event, "value": value])
        }
        n.target = t
        return t
    }

    private func setProps(_ n: Node, _ props: [String: Any], isCreate: Bool) {
        n.quiet = true
        defer { n.quiet = false }
        for (k, v) in props {
            let none = v is NSNull
            if none { n.props.removeValue(forKey: k) } else { n.props[k] = v }
            if n.nativeComponent != nil {
                if k == "id" { n.view.accessibilityIdentifier = none ? nil : (v as? String) }
                else if k == "label" { n.view.accessibilityLabel = none ? nil : "\(v)" }
            } else {
                setProp(n, k, none ? nil : v)
            }
        }
        if let comp = n.nativeComponent, !isCreate {
            comp.update(n.view, n.props, props)
        }
        if n.kind == "List", props["horizontal"] != nil {
            n.lastScrollExtent = -1
        }
        if n.kind == "Tabs", let tabs = n.view as? TabsView {
            let selected = n.props["value"].flatMap { $0 is NSNull ? nil : "\($0)" }
            if isCreate || props["items"] != nil {
                tabs.setItems(n.props["items"] as? [Any] ?? [], selected: selected)
            } else if props["value"] != nil {
                tabs.setSelected(selected)
            }
        }
        if props.keys.contains(where: { ["background", "radius", "border", "shadow"].contains($0) || (n.kind == "Theme" && ["surface", "mode"].contains($0)) }) { restyle(n) }
        if n.nativeComponent == nil, props.keys.contains(where: { ["padding", "paddingX", "paddingY"].contains($0) }) { repad(n) }
        if n.nativeComponent == nil, props.keys.contains(where: { ["textAlign"].contains($0) }) { realignText(n) }
        if n.kind == "Theme", props.keys.contains(where: { ["mode", "accent", "muted"].contains($0) }) { applyTheme(n) }
        if n.nativeComponent == nil, props.keys.contains(where: { ["size", "weight"].contains($0) }) { refont(n) }
    }

    private func resolveMuted(_ n: Node) -> UIColor? {
        if let custom = (n.props["muted"] as? String).flatMap(Renderer.color) { return custom }
        guard let mode = n.props["mode"] as? String else { return nil }
        let dark = mode == "dark" || (mode == "system" && root.traitCollection.userInterfaceStyle == .dark)
        return Renderer.color(dark ? "#9ca3af" : "#6b7280")
    }

    private func propagateMuted(_ n: Node, inherited: UIColor?, inheritedStyle: UIUserInterfaceStyle, inheritedTint: UIColor?) {
        n.parentMuted = inherited
        n.parentStyle = inheritedStyle
        n.parentTint = inheritedTint
        let ownMuted = n.kind == "Theme" ? resolveMuted(n) : nil
        let effectiveMuted = ownMuted ?? inherited
        n.mutedColor = effectiveMuted
        var ownStyle: UIUserInterfaceStyle = .unspecified
        if n.kind == "Theme", let mode = n.props["mode"] as? String {
            ownStyle = mode == "dark" ? .dark : mode == "light" ? .light : .unspecified
        }
        let effectiveStyle = ownStyle != .unspecified ? ownStyle : inheritedStyle
        n.themeStyle = effectiveStyle
        let ownTint = n.kind == "Theme" ? (n.props["accent"] as? String).flatMap(Renderer.color) : nil
        let effectiveTint = ownTint ?? inheritedTint
        n.themeTint = effectiveTint
        if n.kind == "Overlay" {
            n.view.overrideUserInterfaceStyle = effectiveStyle
            n.view.tintColor = effectiveTint
        }
        if let tabs = n.view as? TabsView {
            tabs.setMutedColor(effectiveMuted)
        }
        for c in n.children {
            propagateMuted(c, inherited: effectiveMuted, inheritedStyle: effectiveStyle, inheritedTint: effectiveTint)
        }
    }

    private func applyTheme(_ n: Node) {
        if let mode = n.props["mode"] as? String {
            n.view.overrideUserInterfaceStyle = mode == "dark" ? .dark : mode == "light" ? .light : .unspecified
        } else {
            n.view.overrideUserInterfaceStyle = .unspecified
        }
        n.view.tintColor = (n.props["accent"] as? String).flatMap(Renderer.color)
        propagateMuted(n, inherited: n.parentMuted, inheritedStyle: n.parentStyle, inheritedTint: n.parentTint)
    }

    /// Visual props. Layout props (width, gap, align, grow, ...) are the core's job.
    private func setProp(_ n: Node, _ k: String, _ v: Any?) {
        let view = n.view
        let label = (view as? UILabel) ?? (view as? ToggleView)?.label
        if let icon = view as? IconView {
            if k == "name" { icon.setIcon(v.map { "\($0)" } ?? ""); return }
            if k == "size" { icon.iconSize = CGFloat((v as? Double) ?? 20); return }
            if k == "color" { icon.tintColor = v.flatMap { Renderer.color("\($0)") } ?? .label; return }
        }
        if n.kind == "Time", ["value", "show", "style", "zone"].contains(k) {
            label?.text = Times.show(n.props, locale: localeId)
            refreshAncestorAccessibility(from: view.superview)
            return
        }
        if n.kind == "Format", ["value", "kind", "currency", "decimals", "locale"].contains(k) {
            label?.text = formatNumber(n.props)
            refreshAncestorAccessibility(from: view.superview)
            return
        }
        if let f = view as? UITextField, k == "type" || k == "zone" || (k == "value" && Times.typed(n.props["type"] as? String)) {
            typed(f, n)
            return
        }
        switch k {
        case "text":
            let s = v.map { "\($0)" } ?? ""
            if let b = view as? UIButton { b.setTitle(s, for: .normal) }
            label?.text = s
            refreshAncestorAccessibility(from: view.superview)
        case "value":
            if let t = view as? ToggleView {
                t.toggle.setOn((v as? Bool) ?? false, animated: false)
            } else if let f = view as? UITextField {
                let s = v.map { "\($0)" } ?? ""
                if f.text != s { f.text = s }
            }
        case "placeholder":
            (view as? UITextField)?.placeholder = v.map { "\($0)" }
        case "disabled":
            let enabled = !((v as? Bool) ?? false)
            (view as? UIControl)?.isEnabled = enabled
            (view as? ToggleView)?.toggle.isEnabled = enabled
        case "secure":
            (view as? UITextField)?.isSecureTextEntry = (v as? Bool) ?? false
        case "lines":
            label?.numberOfLines = (v as? Int) ?? 0
        case "src":
            if let img = view as? UIImageView { load(img, v as? String) }
        case "fit":
            let fit = v as? String
            view.contentMode = fit == "cover" ? .scaleAspectFill : fit == "fill" ? .scaleToFill : .scaleAspectFit
        case "id":
            view.accessibilityIdentifier = v as? String
        case "label":
            let lbl = v.map { "\($0)" }
            if let box = view as? PressableBoxView { box.rowLabel = lbl }
            view.accessibilityLabel = lbl
            if view is IconView { view.isAccessibilityElement = (v != nil) }
            refreshAncestorAccessibility(from: view.superview)
        case "color":
            let c = v.flatMap { Renderer.color("\($0)") }
            label?.textColor = c ?? .label
            (view as? UITextField)?.textColor = c ?? .label
            if let b = view as? UIButton { b.setTitleColor(c, for: .normal) }
        case "opacity":
            let alpha = CGFloat(max(0, min(1, (v as? Double) ?? 1)))
            view.alpha = alpha
            (view as? PressableBoxView)?.baseOpacity = alpha
        default:
            break
        }
    }

    private func repad(_ n: Node) {
        let base = (n.props["padding"] as? Double) ?? 0
        let px = CGFloat((n.props["paddingX"] as? Double) ?? base)
        let py = CGFloat((n.props["paddingY"] as? Double) ?? base)
        let insets = UIEdgeInsets(top: py, left: px, bottom: py, right: px)
        (n.view as? PaddedLabel)?.insets = insets
        (n.view as? UIButton)?.contentEdgeInsets = insets
    }

    private func realignText(_ n: Node) {
        let align: NSTextAlignment
        switch n.props["textAlign"] as? String {
        case "center": align = .center
        case "left": align = .left
        case "right": align = .right
        case "end": align = rtl ? .left : .right
        default: align = n.view is UITextField ? (rtl ? .right : .left) : .natural
        }
        (n.view as? UILabel)?.textAlignment = align
        (n.view as? ToggleView)?.label.textAlignment = align
        (n.view as? UITextField)?.textAlignment = align
    }

    private func syncPressable(_ n: Node) {
        guard let box = n.view as? PressableBoxView else { return }
        let pressable = n.events.contains("onPress")
        let disabled = (n.props["disabled"] as? Bool) ?? false
        box.isPressable = pressable
        box.isDisabled = disabled
        let t = n.target ?? target(for: n)
        box.onPress = pressable ? { [weak t] in t?.fire("onPress", NSNull()) } : nil
        if pressable {
            if n.tapRecognizer == nil {
                let rec = UITapGestureRecognizer(target: t, action: #selector(EventTarget.tap))
                rec.delegate = t
                rec.cancelsTouchesInView = false
                box.addGestureRecognizer(rec)
                n.tapRecognizer = rec
            }
            n.tapRecognizer?.isEnabled = !disabled
        } else {
            n.tapRecognizer?.isEnabled = false
        }
        box.syncAccessibility()
        refreshAncestorAccessibility(from: box.superview)
    }

    private func refreshAncestorAccessibility(from view: UIView?) {
        var cur = view
        while let v = cur {
            if let box = v as? PressableBoxView, box.isPressable {
                box.syncAccessibility()
            }
            cur = v.superview
        }
    }

    private func refont(_ n: Node) {
        let size = CGFloat((n.props["size"] as? Double) ?? Double(UIFont.labelFontSize))
        let w = n.props["weight"]
        let bold = (w as? String).map { $0 == "bold" || $0 == "bolder" } ?? (((w as? Double) ?? 400) >= 600)
        let font = UIFont.systemFont(ofSize: size, weight: bold ? .bold : .regular)
        ((n.view as? UILabel) ?? (n.view as? ToggleView)?.label)?.font = font
        (n.view as? UITextField)?.font = font
        (n.view as? UIButton)?.titleLabel?.font = font
    }

    private func restyle(_ n: Node) {
        var bg = (n.props["background"] as? String).flatMap(Renderer.color)
        if bg == nil && n.kind == "Theme" {
            if let surface = n.props["surface"] as? String, let c = Renderer.color(surface) {
                bg = c
            } else if n.props["mode"] != nil {
                bg = .systemBackground
            }
        }
        if n.nativeComponent == nil || n.props["background"] != nil {
            n.view.backgroundColor = bg
        }
        let radius = CGFloat((n.props["radius"] as? Double) ?? 0)
        let shadowLvl = Int(((n.props["shadow"] as? Double) ?? 0).rounded())
        n.view.layer.cornerRadius = radius
        n.view.clipsToBounds = (radius > 0 && shadowLvl <= 0) || n.view is UIImageView
        switch shadowLvl {
        case 1:
            n.view.layer.shadowOpacity = 0.12
            n.view.layer.shadowRadius = 3
            n.view.layer.shadowOffset = CGSize(width: 0, height: 1)
            n.view.layer.shadowColor = UIColor.black.cgColor
        case 2:
            n.view.layer.shadowOpacity = 0.16
            n.view.layer.shadowRadius = 8
            n.view.layer.shadowOffset = CGSize(width: 0, height: 4)
            n.view.layer.shadowColor = UIColor.black.cgColor
        case 3...:
            n.view.layer.shadowOpacity = 0.22
            n.view.layer.shadowRadius = 16
            n.view.layer.shadowOffset = CGSize(width: 0, height: 8)
            n.view.layer.shadowColor = UIColor.black.cgColor
        default:
            n.view.layer.shadowOpacity = 0
            n.view.layer.shadowRadius = 0
            n.view.layer.shadowOffset = .zero
        }
        switch n.props["border"] ?? NSNull() {
        case let width as Double:
            n.view.layer.borderWidth = CGFloat(width)
            n.view.layer.borderColor = UIColor.label.cgColor
        case let spec as String:
            var width: CGFloat = 1
            var color = UIColor.label
            for part in spec.split(separator: " ") {
                if part.hasSuffix("px"), let w = Double(part.dropLast(2)) { width = CGFloat(w) }
                if let c = Renderer.color(String(part)) { color = c }
            }
            n.view.layer.borderWidth = width
            n.view.layer.borderColor = color.cgColor
        default:
            n.view.layer.borderWidth = 0
        }
    }

    private func load(_ img: UIImageView, _ src: String?) {
        img.image = nil
        guard let src = src, src.hasPrefix("https://") || src.hasPrefix("http://"), let url = URL(string: src) else { return }
        URLSession.shared.dataTask(with: url) { data, _, _ in
            guard let data = data, let image = UIImage(data: data) else { return }
            DispatchQueue.main.async { img.image = image }
        }.resume()
    }

    /// CSS-style colors: #rgb, #rrggbb, #rrggbbaa, or a few names.
    static func color(_ s: String) -> UIColor? {
        let names: [String: UIColor] = ["black": .black, "white": .white, "red": .red, "green": .green, "blue": .blue, "gray": .gray, "grey": .gray, "transparent": .clear]
        if let named = names[s.lowercased()] { return named }
        guard s.hasPrefix("#") else { return nil }
        var hex = String(s.dropFirst())
        if hex.count == 3 { hex = hex.map { "\($0)\($0)" }.joined() }
        if hex.count == 6 { hex += "ff" }
        guard hex.count == 8, let v = UInt64(hex, radix: 16) else { return nil }
        return UIColor(red: CGFloat((v >> 24) & 0xff) / 255, green: CGFloat((v >> 16) & 0xff) / 255, blue: CGFloat((v >> 8) & 0xff) / 255, alpha: CGFloat(v & 0xff) / 255)
    }

    // ---------- automation ----------

    /// The window size in points, for overflow checks.
    func viewport() -> [String: Int] {
        let size = root.window?.bounds.size ?? .zero
        return ["w": Int(size.width), "h": Int(size.height)]
    }

    /// Sets an input up for its `type`: a number keypad, or the system's date picker as its
    /// keyboard; and shows its value.
    private func typed(_ f: UITextField, _ n: Node) {
        let type = n.props["type"] as? String ?? ""
        let zone = n.props["zone"] as? String
        f.keyboardType = type == "number" ? .decimalPad : .default
        if ["date", "time", "datetime"].contains(type) {
            let p = Times.picker(type, zone, n.props["value"])
            if let t = n.target { p.addTarget(t, action: #selector(EventTarget.picked(_:)), for: .valueChanged) }
            f.inputView = p
        } else {
            f.inputView = nil
        }
        let s = Times.typed(type) ? Times.text(type, zone, n.props["value"]) : (n.props["value"].map { "\($0)" } ?? "")
        if f.text != s { f.text = s }
    }

    /// An agent typing into a date, time or number input: its text becomes the value, as a
    /// person's entry does (`POST /_tj/input`).
    func forAgent(_ input: [String: Any]) -> [String: Any] {
        guard input["type"] as? String == "ui", let text = input["value"] as? String, let target = input["target"] as? [String: Any] else { return input }
        // By node, id, or the text an agent sees on it: its label or placeholder.
        let byText: (String) -> Node? = { t in self.nodes.values.first { $0.props["label"] as? String == t || $0.props["placeholder"] as? String == t } }
        let node: Node? = (target["node"] as? Int).flatMap { nodes[$0] } ?? (target["id"] as? String).flatMap { id in nodes.values.first { $0.props["id"] as? String == id } } ?? (target["text"] as? String).flatMap(byText)
        guard let n = node, n.kind == "Input", let type = n.props["type"] as? String, Times.typed(type) else { return input }
        var out = input
        out["value"] = Times.value(type, n.props["zone"] as? String, text)
        return out
    }

    /// Adds bounds (points, on screen) and visibility to an inspect tree, like the other hosts.
    func addBounds(_ tree: [[String: Any]]) -> [[String: Any]] {
        tree.map { node in
            var n = node
            // A time or formatted number shows what the platform made of it, so agents read what people see.
            if let id = n["id"] as? Int, let shown = nodes[id], shown.kind == "Time" || shown.kind == "Format", var props = n["props"] as? [String: Any] {
                props["text"] = (shown.view as? UILabel)?.text ?? ""
                n["props"] = props
            }
            if let id = n["id"] as? Int, let v = nodes[id]?.view {
                let frame = v.convert(v.bounds, to: nil)
                let screen = v.window?.bounds ?? .zero
                let visible = v.window != nil && !v.isHidden && frame.width > 0 && frame.height > 0 && frame.intersects(screen)
                n["bounds"] = ["x": Int(frame.minX.rounded()), "y": Int(frame.minY.rounded()), "w": Int(frame.width.rounded()), "h": Int(frame.height.rounded())]
                n["visible"] = visible
            }
            n["children"] = addBounds(n["children"] as? [[String: Any]] ?? [])
            return n
        }
    }

    /// The whole screen as PNG, for visual tests.
    func screenshot() -> Data? {
        guard let window = root.window else { return nil }
        let renderer = UIGraphicsImageRenderer(bounds: window.bounds)
        let image = renderer.image { _ in window.drawHierarchy(in: window.bounds, afterScreenUpdates: true) }
        return image.pngData()
    }
}
