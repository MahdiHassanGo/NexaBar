use objc2::rc::Retained;
use objc2_app_kit::NSColor;

/// User-specified 4-color Botanical Moss / Sage / Olive / Sand palette:
/// - Deep Moss:   rgb(106, 121, 93)  -> primary accent (light), CPU ring
/// - Muted Olive: rgb(142, 145, 98)  -> secondary accent, upload, muted badges
/// - Soft Sage:   rgb(178, 189, 126) -> primary accent (dark), Memory ring, Live indicator, download
/// - Warm Sand:   rgb(217, 210, 139) -> Storage ring, Temperature, warm highlight

#[derive(Clone, Copy)]
pub struct Rgb(pub f64, pub f64, pub f64);

pub const MOSS: Rgb = Rgb(106.0 / 255.0, 121.0 / 255.0, 93.0 / 255.0);
pub const OLIVE: Rgb = Rgb(142.0 / 255.0, 145.0 / 255.0, 98.0 / 255.0);
pub const SAGE: Rgb = Rgb(178.0 / 255.0, 189.0 / 255.0, 126.0 / 255.0);
pub const SAND: Rgb = Rgb(217.0 / 255.0, 210.0 / 255.0, 139.0 / 255.0);
pub const ALERT_RED: Rgb = Rgb(199.0 / 255.0, 93.0 / 255.0, 82.0 / 255.0);

pub const PANEL_WIDTH: f64 = 404.0;
pub const PANEL_HEIGHT: f64 = 612.0;

#[derive(Clone, Copy)]
pub struct Palette {
    pub is_dark: bool,
    pub bg: Rgb,
    pub card: Rgb,
    pub card_alpha: f64,
    pub soft: Rgb,
    pub soft_alpha: f64,
    pub hairline: Rgb,
    pub hairline_alpha: f64,
    pub ink: Rgb,
    pub secondary: Rgb,
    pub muted: Rgb,
    pub accent: Rgb,       // Primary UI accent (high contrast against bg/card)
    pub accent_on_fg: Rgb, // Text color placed on solid accent button
    pub olive: Rgb,
    pub sage: Rgb,
    pub sand: Rgb,
}

impl Palette {
    pub fn for_dark(is_dark: bool) -> Self {
        if is_dark {
            Self {
                is_dark: true,
                bg: Rgb(0.102, 0.110, 0.096),        // #1A1C18 neutral charcoal-olive
                card: Rgb(0.141, 0.153, 0.133),      // #242722 raised neutral surface
                card_alpha: 0.94,
                soft: Rgb(1.0, 1.0, 1.0),
                soft_alpha: 0.06,
                hairline: Rgb(1.0, 1.0, 1.0),
                hairline_alpha: 0.085,
                ink: Rgb(0.925, 0.933, 0.910),       // #ECEEE8
                secondary: Rgb(0.659, 0.678, 0.635), // #A8ADA2
                muted: Rgb(0.478, 0.502, 0.459),     // #7A8075
                accent: SAGE,                        // rgb(178, 189, 126) pops cleanly on dark
                accent_on_fg: Rgb(0.09, 0.11, 0.08),
                olive: OLIVE,
                sage: SAGE,
                sand: SAND,
            }
        } else {
            Self {
                is_dark: false,
                bg: Rgb(0.961, 0.961, 0.949),        // #F5F5F2 calm neutral off-white
                card: Rgb(1.0, 1.0, 1.0),            // clean white card
                card_alpha: 0.92,
                soft: MOSS,
                soft_alpha: 0.075,
                hairline: Rgb(0.14, 0.16, 0.12),
                hairline_alpha: 0.085,
                ink: Rgb(0.122, 0.133, 0.114),       // #1F221D
                secondary: Rgb(0.388, 0.412, 0.369), // #63695E
                muted: Rgb(0.518, 0.541, 0.498),     // #848A7F
                accent: MOSS,                        // rgb(106, 121, 93) >=4.5:1 on white
                accent_on_fg: Rgb(1.0, 1.0, 1.0),
                olive: OLIVE,
                sage: SAGE,
                sand: SAND,
            }
        }
    }
}

pub fn ns_color(rgb: Rgb, alpha: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(rgb.0, rgb.1, rgb.2, alpha)
}
