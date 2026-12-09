use crate::theme::{self, ns_color, Palette, Rgb, ALERT_RED};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSBackingStoreType, NSBezierPath, NSButton, NSColor, NSControl, NSFont, NSImage,
    NSImageScaling, NSImageView, NSLineBreakMode, NSLineCapStyle, NSScrollView,
    NSSegmentedControl, NSSlider, NSSwitch, NSTextAlignment, NSTextField, NSTextView, NSView,
    NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use std::cell::RefCell;

// --- Custom Flipped Container View ---

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "NexaFlippedView"]
    pub struct FlippedView;

    impl FlippedView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

impl FlippedView {
    pub fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let alloc = mtm.alloc::<Self>();
        unsafe { msg_send![alloc, initWithFrame: frame] }
    }
}

// --- Custom Ring Gauge View ---

#[derive(Clone, Copy)]
pub struct RingGaugeState {
    pub percent: f64,
    pub accent: Rgb,
    pub track: Rgb,
    pub is_dark: bool,
}

pub struct RingGaugeIvars {
    state: RefCell<RingGaugeState>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RingGaugeIvars]
    #[name = "NexaRingGaugeView"]
    pub struct RingGaugeView;

    impl RingGaugeView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let st = *self.ivars().state.borrow();
            let pct = if st.percent.is_finite() {
                st.percent.clamp(0.0, 100.0)
            } else {
                0.0
            };

            let bounds = self.bounds();
            let cx = bounds.size.width * 0.5;
            let cy = 36.0;
            let radius = 31.0;

            let track_color = ns_color(st.track, if st.is_dark { 0.16 } else { 0.14 });
            track_color.setStroke();
            let track_path = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                NSPoint::new(cx - radius, cy - radius),
                NSSize::new(radius * 2.0, radius * 2.0),
            ));
            track_path.setLineWidth(4.0);
            track_path.stroke();

            if pct > 0.5 {
                let stroke_rgb = if pct >= 90.0 {
                    ALERT_RED
                } else if pct >= 75.0 {
                    theme::SAND
                } else {
                    st.accent
                };
                ns_color(stroke_rgb, 1.0).setStroke();

                // In flipped coordinates (+y down), -90° is top (12 o'clock)
                let start_deg = -90.0;
                let end_deg = start_deg + (pct / 100.0) * 360.0;
                let arc = NSBezierPath::bezierPath();
                arc.appendBezierPathWithArcWithCenter_radius_startAngle_endAngle_clockwise(
                    NSPoint::new(cx, cy),
                    radius,
                    start_deg,
                    end_deg,
                    false,
                );
                arc.setLineWidth(4.0);
                arc.setLineCapStyle(NSLineCapStyle::Round);
                arc.stroke();
            }
        }
    }
);

impl RingGaugeView {
    pub fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        title: &str,
        symbol: &str,
        percent: f64,
        detail: &str,
        accent: Rgb,
        pal: &Palette,
    ) -> Retained<Self> {
        let alloc = mtm.alloc::<Self>().set_ivars(RingGaugeIvars {
            state: RefCell::new(RingGaugeState {
                percent,
                accent,
                track: accent,
                is_dark: pal.is_dark,
            }),
        });
        let view: Retained<Self> = unsafe { msg_send![super(alloc), initWithFrame: frame] };

        let w = frame.size.width;
        if let Some(icon) = sf_symbol(symbol, 11.0, false) {
            let iv = make_image_view(
                mtm,
                NSRect::new(NSPoint::new((w - 16.0) * 0.5, 16.0), NSSize::new(16.0, 14.0)),
                &icon,
                Some(ns_color(pal.secondary, 1.0)),
            );
            view.addSubview(&iv);
        }

        let pct_label = make_label(
            mtm,
            NSRect::new(NSPoint::new(4.0, 32.0), NSSize::new(w - 8.0, 22.0)),
            &format!("{}%", percent.round() as i32),
            16.5,
            true,
            true,
            ns_color(pal.ink, 1.0),
            NSTextAlignment::Center,
        );
        view.addSubview(&pct_label);

        let title_label = make_label(
            mtm,
            NSRect::new(NSPoint::new(2.0, 74.0), NSSize::new(w - 4.0, 15.0)),
            title,
            11.0,
            true,
            false,
            ns_color(pal.ink, 1.0),
            NSTextAlignment::Center,
        );
        view.addSubview(&title_label);

        let detail_label = make_label(
            mtm,
            NSRect::new(NSPoint::new(2.0, 90.0), NSSize::new(w - 4.0, 13.0)),
            detail,
            9.0,
            false,
            true,
            ns_color(pal.secondary, 1.0),
            NSTextAlignment::Center,
        );
        view.addSubview(&detail_label);

        view
    }
}

// --- CALayer & Control Builders ---

pub fn style_layer(
    view: &NSView,
    fill: Option<(Rgb, f64)>,
    radius: f64,
    border: Option<(Rgb, f64, f64)>,
) {
    view.setWantsLayer(true);
    unsafe {
        let layer: *mut AnyObject = msg_send![view, layer];
        if layer.is_null() {
            return;
        }
        let _: () = msg_send![layer, setCornerRadius: radius];
        if let Some((rgb, alpha)) = fill {
            let color = ns_color(rgb, alpha);
            let cg: *mut AnyObject = msg_send![&*color, CGColor];
            let _: () = msg_send![layer, setBackgroundColor: cg];
        } else {
            let _: () = msg_send![layer, setBackgroundColor: std::ptr::null::<AnyObject>()];
        }
        if let Some((rgb, alpha, width)) = border {
            let color = ns_color(rgb, alpha);
            let cg: *mut AnyObject = msg_send![&*color, CGColor];
            let _: () = msg_send![layer, setBorderColor: cg];
            let _: () = msg_send![layer, setBorderWidth: width];
        } else {
            let _: () = msg_send![layer, setBorderWidth: 0.0f64];
        }
    }
}

pub fn make_card(mtm: MainThreadMarker, frame: NSRect, pal: &Palette, radius: f64) -> Retained<FlippedView> {
    let v = FlippedView::new(mtm, frame);
    style_layer(
        &v,
        Some((pal.card, pal.card_alpha)),
        radius,
        Some((pal.hairline, pal.hairline_alpha, 0.8)),
    );
    v
}

pub fn make_divider(mtm: MainThreadMarker, frame: NSRect, pal: &Palette) -> Retained<FlippedView> {
    let v = FlippedView::new(mtm, frame);
    style_layer(&v, Some((pal.hairline, pal.hairline_alpha)), 0.0, None);
    v
}

pub fn make_label(
    mtm: MainThreadMarker,
    frame: NSRect,
    text: &str,
    size: f64,
    medium: bool,
    monospaced_digits: bool,
    color: Retained<NSColor>,
    alignment: NSTextAlignment,
) -> Retained<NSTextField> {
    let field = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    field.setFrame(frame);
    field.setTextColor(Some(&color));
    field.setAlignment(alignment);
    field.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    let weight = if medium { 0.23f64 } else { 0.0f64 };
    let font = if monospaced_digits {
        NSFont::monospacedDigitSystemFontOfSize_weight(size, weight)
    } else {
        NSFont::systemFontOfSize_weight(size, weight)
    };
    field.setFont(Some(&font));
    field
}

pub fn make_multiline_label(
    mtm: MainThreadMarker,
    frame: NSRect,
    text: &str,
    size: f64,
    color: Retained<NSColor>,
) -> Retained<NSTextField> {
    let field = NSTextField::wrappingLabelWithString(&NSString::from_str(text), mtm);
    field.setFrame(frame);
    field.setTextColor(Some(&color));
    field.setFont(Some(&NSFont::systemFontOfSize(size)));
    field
}

pub fn sf_symbol(name: &str, point_size: f64, medium: bool) -> Option<Retained<NSImage>> {
    let ns_name = NSString::from_str(name);
    let img = NSImage::imageWithSystemSymbolName_accessibilityDescription(&ns_name, None)?;
    unsafe {
        let weight = if medium { 0.23f64 } else { 0.0f64 };
        let cfg: *mut AnyObject = msg_send![
            objc2::class!(NSImageSymbolConfiguration),
            configurationWithPointSize: point_size,
            weight: weight
        ];
        if !cfg.is_null() {
            let configured: Option<Retained<NSImage>> =
                msg_send![&*img, imageWithSymbolConfiguration: cfg];
            if let Some(c) = configured {
                c.setTemplate(true);
                return Some(c);
            }
        }
    }
    img.setTemplate(true);
    Some(img)
}

pub fn make_image_view(
    mtm: MainThreadMarker,
    frame: NSRect,
    image: &NSImage,
    tint: Option<Retained<NSColor>>,
) -> Retained<NSImageView> {
    let iv = NSImageView::initWithFrame(mtm.alloc(), frame);
    iv.setImage(Some(image));
    iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
    if let Some(c) = tint {
        unsafe {
            let _: () = msg_send![&*iv, setContentTintColor: &*c];
        }
    }
    iv
}

pub fn make_button(
    mtm: MainThreadMarker,
    frame: NSRect,
    title: &str,
    target: &AnyObject,
    action: objc2::runtime::Sel,
    tag: isize,
    tooltip: Option<&str>,
) -> Retained<NSButton> {
    let btn = unsafe {
        NSButton::buttonWithTitle_target_action(
            &NSString::from_str(title),
            Some(target),
            Some(action),
            mtm,
        )
    };
    btn.setFrame(frame);
    btn.setBordered(false);
    btn.setTag(tag);
    if let Some(tip) = tooltip {
        btn.setToolTip(Some(&NSString::from_str(tip)));
    }
    btn
}

pub fn make_pill_button(
    mtm: MainThreadMarker,
    frame: NSRect,
    title: &str,
    prominent: bool,
    pal: &Palette,
    target: &AnyObject,
    action: objc2::runtime::Sel,
    tag: isize,
) -> Retained<NSButton> {
    let btn = make_button(mtm, frame, title, target, action, tag, None);
    let fg = if prominent {
        ns_color(pal.accent_on_fg, 1.0)
    } else {
        ns_color(pal.ink, 1.0)
    };
    let font = NSFont::systemFontOfSize_weight(11.5, 0.23);
    unsafe {
        let attr_cls = objc2::class!(NSAttributedString);
        let keys = [
            NSString::from_str("NSFont"),
            NSString::from_str("NSColor"),
        ];
        let vals: [&AnyObject; 2] = [
            (&*font as *const NSFont as *const AnyObject).as_ref().unwrap(),
            (&*fg as *const NSColor as *const AnyObject).as_ref().unwrap(),
        ];
        let dict = objc2_foundation::NSDictionary::from_slices(&[&*keys[0], &*keys[1]], &vals);
        let ns_title = NSString::from_str(title);
        let attr: Retained<objc2_foundation::NSAttributedString> =
            msg_send![msg_send![attr_cls, alloc], initWithString: &*ns_title, attributes: &*dict];
        btn.setAttributedTitle(&attr);
    }
    style_layer(
        &btn,
        Some(if prominent {
            (pal.accent, 1.0)
        } else {
            (pal.soft, pal.soft_alpha)
        }),
        10.0,
        if prominent {
            None
        } else {
            Some((pal.hairline, pal.hairline_alpha, 0.7))
        },
    );
    btn
}

pub fn make_slider(
    mtm: MainThreadMarker,
    frame: NSRect,
    value: f64,
    pal: &Palette,
    target: &AnyObject,
    action: objc2::runtime::Sel,
    tag: isize,
) -> Retained<NSSlider> {
    let slider = unsafe {
        NSSlider::sliderWithValue_minValue_maxValue_target_action(
            value.clamp(0.0, 1.0),
            0.0,
            1.0,
            Some(target),
            Some(action),
            mtm,
        )
    };
    slider.setFrame(frame);
    slider.setTag(tag);
    slider.setContinuous(true);
    let tint = ns_color(pal.accent, 1.0);
    unsafe {
        let _: () = msg_send![&*slider, setTrackFillColor: &*tint];
    }
    slider
}

pub fn make_switch(
    mtm: MainThreadMarker,
    frame: NSRect,
    on: bool,
    target: &AnyObject,
    action: objc2::runtime::Sel,
    tag: isize,
) -> Retained<NSSwitch> {
    let sw = NSSwitch::initWithFrame(mtm.alloc(), frame);
    sw.setState(if on { 1 } else { 0 });
    sw.setControlSize(objc2_app_kit::NSControlSize::Small);
    sw.setTag(tag);
    unsafe {
        sw.setTarget(Some(target));
        sw.setAction(Some(action));
    }
    let _ = std::ptr::null::<NSControl>();
    sw
}

pub fn make_segmented(
    mtm: MainThreadMarker,
    frame: NSRect,
    labels: &[&str],
    selected: usize,
    target: &AnyObject,
    action: objc2::runtime::Sel,
    tag: isize,
) -> Retained<NSSegmentedControl> {
    let strs: Vec<Retained<NSString>> = labels.iter().map(|s| NSString::from_str(s)).collect();
    let refs: Vec<&NSString> = strs.iter().map(|s| &**s).collect();
    let arr = objc2_foundation::NSArray::from_slice(&refs);
    let seg = unsafe {
        NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
            &arr,
            objc2_app_kit::NSSegmentSwitchTracking::SelectOne,
            Some(target),
            Some(action),
            mtm,
        )
    };
    seg.setFrame(frame);
    seg.setTag(tag);
    seg.setSelectedSegment(selected as isize);
    seg
}

pub fn make_scroll_view(mtm: MainThreadMarker, frame: NSRect, doc: &NSView) -> Retained<NSScrollView> {
    let sv = NSScrollView::initWithFrame(mtm.alloc(), frame);
    sv.setDrawsBackground(false);
    sv.setHasVerticalScroller(true);
    sv.setHasHorizontalScroller(false);
    sv.setAutohidesScrollers(true);
    sv.setDocumentView(Some(doc));
    sv
}

pub fn make_section_heading(
    mtm: MainThreadMarker,
    y: f64,
    width: f64,
    title: &str,
    detail: &str,
    pal: &Palette,
) -> Retained<FlippedView> {
    let row = FlippedView::new(mtm, NSRect::new(NSPoint::new(0.0, y), NSSize::new(width, 16.0)));
    let left = make_label(
        mtm,
        NSRect::new(NSPoint::new(2.0, 0.0), NSSize::new(width * 0.65, 16.0)),
        &title.to_uppercase(),
        10.0,
        true,
        false,
        ns_color(pal.secondary, 1.0),
        NSTextAlignment::Left,
    );
    row.addSubview(&left);
    if !detail.is_empty() {
        let right = make_label(
            mtm,
            NSRect::new(NSPoint::new(width * 0.5, 0.0), NSSize::new(width * 0.5 - 2.0, 16.0)),
            detail,
            10.0,
            false,
            false,
            ns_color(pal.secondary, 1.0),
            NSTextAlignment::Right,
        );
        row.addSubview(&right);
    }
    row
}

pub fn resolve_is_dark(pref: &str) -> bool {
    match pref {
        "dark" => true,
        "light" => false,
        _ => {
            if let Some(mtm) = MainThreadMarker::new() {
                let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
                let eff: Option<Retained<NSAppearance>> =
                    unsafe { msg_send![&*app, effectiveAppearance] };
                if let Some(appearance) = eff {
                    let best = unsafe {
                        appearance.bestMatchFromAppearancesWithNames(
                            &objc2_foundation::NSArray::from_slice(&[
                                NSAppearanceNameAqua,
                                NSAppearanceNameDarkAqua,
                            ]),
                        )
                    };
                    return unsafe { best.map(|b| &*b == NSAppearanceNameDarkAqua).unwrap_or(false) };
                }
            }
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::resolve_is_dark;

    #[test]
    fn resolve_is_dark_handles_all_modes_without_panic() {
        assert!(resolve_is_dark("dark"));
        assert!(!resolve_is_dark("light"));
        let _ = resolve_is_dark("system");
    }
}

pub fn apply_appearance(view: &NSView, pref: &str) {
    let name = match pref {
        "light" => unsafe { NSAppearance::appearanceNamed(NSAppearanceNameAqua) },
        "dark" => unsafe { NSAppearance::appearanceNamed(NSAppearanceNameDarkAqua) },
        _ => None,
    };
    view.setAppearance(name.as_deref());
}

// --- Floating Patch Notes / Update Windows ---

pub fn build_notes_window(
    mtm: MainThreadMarker,
    title_text: &str,
    subtitle_text: &str,
    body_text: &str,
    symbol: &str,
    primary_label: &str,
    primary_tag: isize,
    secondary_label: Option<&str>,
    secondary_tag: isize,
    pal: &Palette,
    target: &AnyObject,
    action: objc2::runtime::Sel,
) -> Retained<NSWindow> {
    let w = 440.0;
    let h = 480.0;
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::FullSizeContentView;
    let win = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, h)),
            style,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    win.setTitle(&NSString::from_str(title_text));
    win.setTitlebarAppearsTransparent(true);
    win.setMovableByWindowBackground(true);
    unsafe { win.setReleasedWhenClosed(false) };

    let root = FlippedView::new(mtm, NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, h)));
    style_layer(&root, Some((pal.bg, 1.0)), 0.0, None);

    // Header icon box
    let icon_box = FlippedView::new(mtm, NSRect::new(NSPoint::new(24.0, 32.0), NSSize::new(44.0, 44.0)));
    style_layer(&icon_box, Some((pal.accent, 0.14)), 12.0, None);
    if let Some(sym) = sf_symbol(symbol, 20.0, true) {
        let iv = make_image_view(
            mtm,
            NSRect::new(NSPoint::new(10.0, 10.0), NSSize::new(24.0, 24.0)),
            &sym,
            Some(ns_color(pal.accent, 1.0)),
        );
        icon_box.addSubview(&iv);
    }
    root.addSubview(&icon_box);

    let title_lbl = make_label(
        mtm,
        NSRect::new(NSPoint::new(80.0, 34.0), NSSize::new(w - 104.0, 22.0)),
        title_text,
        16.0,
        true,
        false,
        ns_color(pal.ink, 1.0),
        NSTextAlignment::Left,
    );
    root.addSubview(&title_lbl);

    let sub_lbl = make_label(
        mtm,
        NSRect::new(NSPoint::new(80.0, 56.0), NSSize::new(w - 104.0, 16.0)),
        subtitle_text,
        11.0,
        false,
        false,
        ns_color(pal.secondary, 1.0),
        NSTextAlignment::Left,
    );
    root.addSubview(&sub_lbl);

    // Scrollable patch notes box
    let card = make_card(
        mtm,
        NSRect::new(NSPoint::new(24.0, 92.0), NSSize::new(w - 48.0, 316.0)),
        pal,
        14.0,
    );
    let tv = NSTextView::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w - 68.0, 296.0)),
    );
    tv.setEditable(false);
    tv.setSelectable(true);
    tv.setDrawsBackground(false);
    tv.setVerticallyResizable(true);
    tv.setHorizontallyResizable(false);
    tv.setMinSize(NSSize::new(0.0, 296.0));
    tv.setMaxSize(NSSize::new(w - 68.0, f64::MAX));
    tv.setTextColor(Some(&ns_color(pal.ink, 1.0)));
    tv.setFont(Some(&NSFont::systemFontOfSize(12.0)));
    let clean_body = if body_text.trim().is_empty() {
        "This update includes performance improvements and stability fixes."
    } else {
        body_text.trim()
    };
    tv.setString(&NSString::from_str(clean_body));
    tv.sizeToFit();
    let sv = make_scroll_view(
        mtm,
        NSRect::new(NSPoint::new(10.0, 10.0), NSSize::new(w - 68.0, 296.0)),
        &tv,
    );
    card.addSubview(&sv);
    root.addSubview(&card);

    // Footer buttons
    let gh_btn = make_pill_button(
        mtm,
        NSRect::new(NSPoint::new(24.0, 424.0), NSSize::new(124.0, 34.0)),
        "View on GitHub",
        false,
        pal,
        target,
        action,
        9001,
    );
    root.addSubview(&gh_btn);

    if let Some(sec) = secondary_label {
        let sec_btn = make_pill_button(
            mtm,
            NSRect::new(NSPoint::new(w - 224.0, 424.0), NSSize::new(88.0, 34.0)),
            sec,
            false,
            pal,
            target,
            action,
            secondary_tag,
        );
        root.addSubview(&sec_btn);
    }

    let ok_btn = make_pill_button(
        mtm,
        NSRect::new(NSPoint::new(w - 124.0, 424.0), NSSize::new(100.0, 34.0)),
        primary_label,
        true,
        pal,
        target,
        action,
        primary_tag,
    );
    root.addSubview(&ok_btn);

    win.setContentView(Some(&root));
    win.center();
    win
}
