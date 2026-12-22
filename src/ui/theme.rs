//! Design tokens. Every colour used by the UI comes from a [`Theme`]; nothing in
//! `ui/` outside this file hardcodes a colour. Sizes, radii and durations come
//! from [`tokens`] (see docs/design/v0.8-ui.md).

use eframe::egui::{self, vec2, Color32, CornerRadius, FontFamily, FontId, Margin, Shadow, Stroke, TextStyle};

/// The design system's fixed scales. Pages never invent their own sizes.
pub mod tokens {
    // The whole scale is kept even where a step is unused today, so new
    // code picks a step instead of a new number.

    // Type scale (points).
    /// Page title.
    pub const DISPLAY: f32 = 22.0;
    /// Dialog titles.
    pub const DIALOG_TITLE: f32 = 17.0;
    /// Section and card titles.
    pub const TITLE: f32 = 15.0;
    /// Body text (egui's `TextStyle::Body`).
    pub const BODY: f32 = 14.0;
    /// Buttons.
    pub const BUTTON: f32 = 13.5;
    /// Descriptions, the page subtitle, secondary lines.
    pub const NOTE: f32 = 12.5;
    /// Pills, legends, axis labels.
    pub const CAPTION: f32 = 12.0;
    /// Section labels, metric captions, column headers (semibold, caps).
    pub const OVERLINE: f32 = 11.0;
    /// Letter spacing of overlines.
    pub const OVERLINE_TRACKING: f32 = 0.8;
    /// Stat values.
    pub const METRIC: f32 = 20.0;
    /// Primary numbers on metric cards.
    pub const METRIC_LARGE: f32 = 24.0;

    // Spacing scale (points).
    pub const SP_S: f32 = 8.0;
    pub const SP_M: f32 = 12.0;
    pub const SP_L: f32 = 16.0;
    pub const SP_XL: f32 = 24.0;
    /// Left page gutter.
    pub const GUTTER_LEFT: f32 = 24.0;
    /// Right page margin; the scroll-bar lane sits inside it.
    pub const GUTTER_RIGHT: f32 = 8.0;
    /// Always reserved for the page's scroll bar, so the right edge of the
    /// content never moves when a page starts to scroll.
    pub const SCROLL_LANE: f32 = 14.0;
    /// Widest a reading page gets (left-aligned) before lines get hard to follow.
    pub const MAX_CONTENT: f32 = 1040.0;

    // Corner radii.
    pub const R_XS: u8 = 4;
    pub const R_SM: u8 = 6;
    pub const R_CONTROL: u8 = 7;
    pub const R_PANEL: u8 = 8;
    /// Raised cards (metric cards, row groups).
    pub const R_CARD: u8 = 10;
    pub const R_DIALOG: u8 = 12;

    // Motion (seconds); one easing: cubic ease-out.
    pub const FAST: f32 = 0.12;
    pub const SLOW: f32 = 0.22;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ThemeId {
    #[default]
    Oled,
    Graphite,
    Midnight,
    Forest,
    Amethyst,
    Ember,
    Light,
    Paper,
}

impl ThemeId {
    pub const ALL: [ThemeId; 8] = [
        ThemeId::Oled,
        ThemeId::Graphite,
        ThemeId::Midnight,
        ThemeId::Forest,
        ThemeId::Amethyst,
        ThemeId::Ember,
        ThemeId::Light,
        ThemeId::Paper,
    ];

    /// Saved in settings.json. 0.7 ids are unchanged; never rename one.
    pub fn as_str(self) -> &'static str {
        match self {
            ThemeId::Oled => "oled",
            ThemeId::Graphite => "graphite",
            ThemeId::Midnight => "midnight",
            ThemeId::Forest => "forest",
            ThemeId::Amethyst => "amethyst",
            ThemeId::Ember => "ember",
            ThemeId::Light => "light",
            ThemeId::Paper => "paper",
        }
    }

    /// Unknown ids fall back to `None`; callers default to OLED.
    pub fn from_str(s: &str) -> Option<ThemeId> {
        let s = s.trim();
        ThemeId::ALL.into_iter().find(|t| t.as_str().eq_ignore_ascii_case(s))
    }

    pub fn name(self) -> &'static str {
        match self {
            ThemeId::Oled => "OLED Black",
            ThemeId::Graphite => "Graphite",
            ThemeId::Midnight => "Midnight",
            ThemeId::Forest => "Forest",
            ThemeId::Amethyst => "Amethyst",
            ThemeId::Ember => "Ember",
            ThemeId::Light => "Light",
            ThemeId::Paper => "Paper",
        }
    }

    /// One line on the theme's character (Settings tooltip).
    pub fn describe(self) -> &'static str {
        match self {
            ThemeId::Oled => "True black. Easiest on OLED panels and in a dark room.",
            ThemeId::Graphite => "Neutral dark grey with soft contrast for long sessions.",
            ThemeId::Midnight => "Deep blue-slate dark.",
            ThemeId::Forest => "Black with a green tint.",
            ThemeId::Amethyst => "Black with a violet tint.",
            ThemeId::Ember => "Black with a warm, low-blue tint.",
            ThemeId::Light => "Cool neutral light for bright rooms.",
            ThemeId::Paper => "Warm light with ink-blue accents.",
        }
    }
}

/// Accent presets offered on the Settings page, in hue order (neutrals first).
/// Names of 0.7 presets are unchanged; accents are saved as hex, not by name.
pub const ACCENT_PRESETS: [(&str, Color32); 14] = [
    ("Off-White", rgb(0xED, 0xEB, 0xE3)),
    ("Silver", rgb(0xB4, 0xBE, 0xCC)),
    ("Red", rgb(0xFF, 0x64, 0x6E)),
    ("Orange", rgb(0xFF, 0x9B, 0x58)),
    ("Gold", rgb(0xE8, 0xBD, 0x59)),
    ("Lime", rgb(0xA4, 0xD6, 0x5E)),
    ("Emerald", rgb(0x35, 0xD6, 0xA0)),
    ("Teal", rgb(0x2E, 0xC4, 0xB6)),
    ("Cyan", rgb(0x43, 0xD9, 0xE8)),
    ("Sky", rgb(0x5A, 0xB4, 0xFF)),
    ("Blue", rgb(0x64, 0x95, 0xFF)),
    ("Indigo", rgb(0x8B, 0x8D, 0xFF)),
    ("Purple", rgb(0xB5, 0x8A, 0xFF)),
    ("Pink", rgb(0xF1, 0x7D, 0xBB)),
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub id: ThemeId,
    pub name: &'static str,
    pub bg: Color32,
    pub sidebar: Color32,
    pub card: Color32,
    pub elevated: Color32,
    pub border: Color32,
    pub text: Color32,
    pub text_muted: Color32,
    pub accent: Color32,
    /// The accent as a line or text colour: the accent itself unless it is
    /// too close to the sheet (below 4.5:1), then nudged towards the text
    /// colour until it reads as text. Links, accent pills, graph lines,
    /// rails, focus rings, outlines.
    pub accent_ink: Color32,
    pub on_accent: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub danger: Color32,
    pub info: Color32,
    pub graph_primary: Color32,
    pub graph_secondary: Color32,
    pub graph_grid: Color32,
    pub is_light: bool,
    /// Glass effects (Settings, Appearance): translucent sheet over a softly lit
    /// base. Off = the same layers, fully opaque.
    pub glass: bool,
    /// The window shows Windows' own backdrop material (Mica or Acrylic) behind
    /// the title bar and sidebar this frame (see ui::glass). Set per frame.
    pub see_through: bool,
    /// Floating surfaces (menus, tooltips, dialogs) sit on a blurred copy of
    /// what is beneath them (see ui::glass). Set per frame.
    pub frosted: bool,
    /// Performance Mode: no glass, shadows, gradients or highlights. Same
    /// colours and layout.
    pub lite: bool,
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// Raw palette of a built-in theme (before accent override / derived tokens).
struct Base {
    bg: Color32,
    sidebar: Color32,
    card: Color32,
    elevated: Color32,
    border: Color32,
    text: Color32,
    muted: Color32,
    accent: Color32,
    success: Color32,
    warning: Color32,
    danger: Color32,
    info: Color32,
    light: bool,
}

const DARK_SUCCESS: Color32 = rgb(0x3D, 0xDC, 0x97);
const DARK_WARNING: Color32 = rgb(0xF5, 0xB1, 0x4C);
const DARK_DANGER: Color32 = rgb(0xFF, 0x5C, 0x5C);
const DARK_INFO: Color32 = rgb(0x6C, 0xA8, 0xFF);

fn base(id: ThemeId) -> Base {
    match id {
        ThemeId::Oled => Base {
            bg: rgb(0x05, 0x05, 0x05),
            sidebar: rgb(0x09, 0x09, 0x09),
            card: rgb(0x11, 0x11, 0x11),
            elevated: rgb(0x19, 0x19, 0x19),
            border: rgb(0x29, 0x29, 0x29),
            text: rgb(0xF2, 0xF0, 0xE9),
            muted: rgb(0x92, 0x91, 0x8C),
            accent: rgb(0xED, 0xEB, 0xE3),
            success: DARK_SUCCESS,
            warning: DARK_WARNING,
            danger: DARK_DANGER,
            info: DARK_INFO,
            light: false,
        },
        // Neutral grey, slightly cool, softer than OLED for long sessions.
        ThemeId::Graphite => Base {
            bg: rgb(0x15, 0x16, 0x19),
            sidebar: rgb(0x1A, 0x1B, 0x1F),
            card: rgb(0x22, 0x24, 0x29),
            elevated: rgb(0x2A, 0x2C, 0x32),
            border: rgb(0x36, 0x39, 0x40),
            text: rgb(0xEC, 0xED, 0xF0),
            muted: rgb(0xA0, 0xA4, 0xAD),
            accent: rgb(0x8C, 0xB4, 0xFF),
            success: rgb(0x4A, 0xD8, 0x9C),
            warning: rgb(0xF2, 0xB8, 0x5A),
            danger: rgb(0xFF, 0x6B, 0x6B),
            info: rgb(0x7C, 0xB2, 0xFF),
            light: false,
        },
        // Deep blue-slate: surfaces step up in blue, not grey.
        ThemeId::Midnight => Base {
            bg: rgb(0x0C, 0x11, 0x1D),
            sidebar: rgb(0x10, 0x16, 0x25),
            card: rgb(0x17, 0x1F, 0x31),
            elevated: rgb(0x1E, 0x28, 0x3D),
            border: rgb(0x2A, 0x36, 0x50),
            text: rgb(0xE9, 0xED, 0xF6),
            muted: rgb(0x9A, 0xA6, 0xBF),
            accent: rgb(0x7D, 0x9C, 0xFF),
            success: rgb(0x4A, 0xE0, 0xA0),
            warning: rgb(0xF7, 0xBA, 0x5C),
            danger: rgb(0xFF, 0x6E, 0x6E),
            info: rgb(0x7E, 0xB4, 0xFF),
            light: false,
        },
        ThemeId::Forest => Base {
            bg: rgb(0x06, 0x0B, 0x08),
            sidebar: rgb(0x09, 0x11, 0x0C),
            card: rgb(0x0F, 0x19, 0x12),
            elevated: rgb(0x16, 0x23, 0x1A),
            border: rgb(0x22, 0x35, 0x2A),
            text: rgb(0xE8, 0xF1, 0xEA),
            muted: rgb(0x8F, 0xA5, 0x97),
            accent: rgb(0x54, 0xD6, 0x9A),
            success: DARK_SUCCESS,
            warning: DARK_WARNING,
            danger: DARK_DANGER,
            info: DARK_INFO,
            light: false,
        },
        ThemeId::Amethyst => Base {
            bg: rgb(0x0A, 0x07, 0x10),
            sidebar: rgb(0x0F, 0x0B, 0x17),
            card: rgb(0x16, 0x10, 0x21),
            elevated: rgb(0x1F, 0x17, 0x2E),
            border: rgb(0x2E, 0x24, 0x42),
            text: rgb(0xEF, 0xEA, 0xF7),
            muted: rgb(0xA3, 0x97, 0xB8),
            accent: rgb(0xB5, 0x8A, 0xFF),
            success: DARK_SUCCESS,
            warning: DARK_WARNING,
            danger: DARK_DANGER,
            info: DARK_INFO,
            light: false,
        },
        ThemeId::Ember => Base {
            bg: rgb(0x0D, 0x0A, 0x08),
            sidebar: rgb(0x13, 0x10, 0x0D),
            card: rgb(0x1A, 0x16, 0x13),
            elevated: rgb(0x24, 0x1E, 0x1A),
            border: rgb(0x35, 0x2C, 0x25),
            text: rgb(0xF3, 0xEC, 0xE4),
            muted: rgb(0xA8, 0x99, 0x8B),
            accent: rgb(0xFF, 0x9B, 0x58),
            success: DARK_SUCCESS,
            warning: rgb(0xF7, 0xC3, 0x5F),
            danger: DARK_DANGER,
            info: DARK_INFO,
            light: false,
        },
        ThemeId::Light => Base {
            bg: rgb(0xF2, 0xF4, 0xF7),
            sidebar: rgb(0xE8, 0xEB, 0xF0),
            card: rgb(0xFF, 0xFF, 0xFF),
            elevated: rgb(0xF6, 0xF7, 0xF9),
            border: rgb(0xD6, 0xDB, 0xE2),
            text: rgb(0x14, 0x17, 0x1C),
            muted: rgb(0x58, 0x5F, 0x69),
            accent: rgb(0x1F, 0x93, 0x70),
            // A shade darker than before 0.9.0, so badge text on its own
            // tint reaches 4.5:1 (it was 4.1 to 4.4).
            success: rgb(0x18, 0x77, 0x4D),
            warning: rgb(0x9B, 0x5A, 0x00),
            danger: rgb(0xC2, 0x31, 0x31),
            info: rgb(0x23, 0x63, 0xC9),
            light: true,
        },
        // Warm off-white and ink: printed-page calm, lower blue light.
        ThemeId::Paper => Base {
            bg: rgb(0xF2, 0xEE, 0xE6),
            sidebar: rgb(0xEA, 0xE5, 0xDA),
            card: rgb(0xFF, 0xFD, 0xF8),
            elevated: rgb(0xF8, 0xF4, 0xEC),
            border: rgb(0xDB, 0xD3, 0xC4),
            text: rgb(0x1F, 0x1B, 0x16),
            muted: rgb(0x5F, 0x58, 0x4C),
            accent: rgb(0x2D, 0x5B, 0xA6),
            success: rgb(0x1D, 0x77, 0x4A),
            warning: rgb(0x96, 0x58, 0x00),
            danger: rgb(0xB5, 0x30, 0x28),
            info: rgb(0x2A, 0x5F, 0x9E),
            light: true,
        },
    }
}

/// `accent` moved towards `text` until it reaches 4.5:1 against every surface
/// in `against`. The ink is also a text colour (links, accent pills, tonal
/// buttons), so it meets WCAG's minimum for normal text, not only the 3:1
/// for graphics. Only light themes need the nudge: on the dark themes every
/// preset accent already passes as it is.
fn ink(accent: Color32, text: Color32, against: &[Color32]) -> Color32 {
    let worst = |c: Color32| against.iter().map(|b| contrast_ratio(c, *b)).fold(f64::MAX, f64::min);
    (0..=20).map(|i| mix(accent, text, i as f32 * 0.05)).find(|c| worst(*c) >= 4.5).unwrap_or(text)
}

impl Theme {
    /// Build a theme from its id, optionally overriding the accent colour.
    pub fn build(id: ThemeId, accent_override: Option<Color32>) -> Theme {
        let b = base(id);
        let accent = accent_override.unwrap_or(b.accent);
        let sheet = mix(b.bg, b.card, 0.6);
        let accent_ink = ink(accent, b.text, &[b.card, b.bg, b.sidebar, sheet]);
        // A second series must not look like the first: with a blue accent
        // the info blue would, so it falls back to a neutral.
        let close = |a: Color32, c: Color32| {
            let d = |x: u8, y: u8| (x as f32 - y as f32).powi(2);
            (d(a.r(), c.r()) + d(a.g(), c.g()) + d(a.b(), c.b())).sqrt() < 90.0
        };
        let graph_secondary = if close(accent_ink, b.info) { mix(b.text, b.bg, 0.3) } else { b.info };
        Theme {
            id,
            name: id.name(),
            bg: b.bg,
            sidebar: b.sidebar,
            card: b.card,
            elevated: b.elevated,
            border: b.border,
            text: b.text,
            text_muted: b.muted,
            accent,
            accent_ink,
            on_accent: on_color(accent),
            success: b.success,
            warning: b.warning,
            danger: b.danger,
            info: b.info,
            graph_primary: accent_ink,
            graph_secondary,
            graph_grid: mix(b.border, b.card, 0.45),
            is_light: b.light,
            glass: true,
            see_through: false,
            frosted: false,
            lite: false,
        }
    }

    // ---- derived tokens (kept here so no other file needs a literal colour) ----

    // ---- layers: base (title bar, sidebar) -> sheet (page content) -> wells ----

    /// The same theme with glass effects on or off.
    pub fn with_glass(mut self, on: bool) -> Theme {
        self.glass = on && !self.lite;
        self
    }

    /// The same theme in Performance Mode (on) or not. Performance Mode also
    /// turns glass off; turning it off leaves glass as `with_glass` set it.
    pub fn with_lite(mut self, on: bool) -> Theme {
        self.lite = on;
        if on {
            self.glass = false;
        }
        self
    }

    /// Window base layer behind the title bar and sidebar.
    pub fn base(&self) -> Color32 {
        if self.glass {
            self.bg
        } else {
            self.sidebar
        }
    }

    /// Opaque colour of the content sheet. Text contrast is checked against it.
    pub fn sheet_solid(&self) -> Color32 {
        if self.is_light {
            self.card
        } else {
            mix(self.bg, self.card, 0.6)
        }
    }

    /// Content sheet fill: translucent over the lit base with glass, else solid.
    pub fn sheet(&self) -> Color32 {
        let s = self.sheet_solid();
        if !self.glass {
            s
        } else if self.see_through {
            // Over the native backdrop the content stays crisp: only a hint shows.
            with_alpha(s, if self.is_light { 0.90 } else { 0.92 })
        } else {
            with_alpha(s, if self.is_light { 0.80 } else { 0.78 })
        }
    }

    /// Inset well (graphs, inputs, lists that need a frame) on the sheet.
    pub fn well(&self) -> Color32 {
        if self.is_light {
            mix(self.bg, self.card, 0.55)
        } else {
            mix(self.bg, self.sheet_solid(), 0.35)
        }
    }

    /// Outline of a control (inputs, checkboxes, secondary buttons, chips, the
    /// off switch). The same as `border` except on the light themes, where
    /// `border` (about 1.4:1 on a card) made controls hard to make out: a
    /// darker shade in each theme's own grey, about 3:1 on a card (WCAG's
    /// minimum for UI components) and 2.7-2.8:1 on the page background.
    /// Card frames and hairlines keep `border`, so the themes stay light.
    pub fn control_border(&self) -> Color32 {
        match self.id {
            ThemeId::Light => rgb(0x8C, 0x94, 0xA0),
            ThemeId::Paper => rgb(0x9A, 0x90, 0x7F),
            _ => self.border,
        }
    }

    /// Hairline between sections and rows.
    pub fn separator(&self) -> Color32 {
        mix(self.sheet_solid(), self.border, if self.is_light { 0.9 } else { 0.8 })
    }

    /// Soft accent light on the base layer (glass only; premultiplied).
    pub fn glow(&self) -> Color32 {
        self.accent.gamma_multiply(if self.is_light { 0.16 } else { 0.20 })
    }

    /// How much of the base colour covers Windows' backdrop material, per
    /// theme: enough to keep each theme's own character and text contrast,
    /// little enough that the blurred desktop reads through.
    fn chrome_alpha(&self) -> f32 {
        match self.id {
            ThemeId::Oled => 0.66,
            ThemeId::Graphite => 0.6,
            ThemeId::Midnight => 0.58,
            ThemeId::Forest => 0.56,
            ThemeId::Amethyst => 0.54,
            ThemeId::Ember => 0.56,
            ThemeId::Light => 0.52,
            ThemeId::Paper => 0.56,
        }
    }

    /// What the base layer is painted with: translucent over the native
    /// backdrop, otherwise the solid base.
    pub fn base_fill(&self) -> Color32 {
        if self.see_through {
            with_alpha(self.base(), self.chrome_alpha())
        } else {
            self.base()
        }
    }

    /// Floating surface fill: translucent over its blurred backdrop when
    /// frosted, otherwise the opaque floating colour.
    pub fn floating_glass(&self) -> Color32 {
        if self.frosted {
            with_alpha(self.floating(), if self.is_light { 0.80 } else { 0.76 })
        } else {
            self.floating()
        }
    }

    /// The frame of a dialog over the dimmed window.
    pub fn dialog_frame(&self, margin: i8) -> egui::Frame {
        egui::Frame::new()
            .fill(self.floating_glass())
            .stroke(Stroke::new(1.0_f32, self.border))
            .corner_radius(tokens::R_DIALOG)
            .inner_margin(margin)
            .shadow(self.shadow(8, 28))
    }

    /// Floating surfaces (dialogs, toasts, menus, tooltips): a step above the
    /// sheet, always opaque so text over content stays readable.
    pub fn floating(&self) -> Color32 {
        if self.is_light {
            self.card
        } else {
            mix(self.card, self.elevated, 0.6)
        }
    }

    /// Fill of the selected navigation item.
    pub fn nav_selected(&self) -> Color32 {
        mix(self.base(), self.accent, if self.is_light { 0.13 } else { 0.15 })
    }

    /// Hovered fill for neutral surfaces (nav items, title bar buttons).
    pub fn hover(&self) -> Color32 {
        mix(self.elevated, self.text, if self.is_light { 0.05 } else { 0.04 })
    }

    /// Pressed fill for neutral surfaces.
    pub fn pressed(&self) -> Color32 {
        mix(self.elevated, self.text, if self.is_light { 0.10 } else { 0.09 })
    }

    /// Low-alpha tint of a semantic colour for pill / badge backgrounds.
    pub fn tint(&self, c: Color32) -> Color32 {
        mix(self.card, c, if self.is_light { 0.12 } else { 0.14 })
    }

    pub fn graph_bg(&self) -> Color32 {
        if self.is_light {
            self.elevated
        } else {
            mix(self.card, self.bg, 0.5)
        }
    }

    pub fn backdrop(&self) -> Color32 {
        Color32::from_black_alpha(if self.is_light { 90 } else { 170 })
    }

    /// Drop shadow of a floating surface (none in Performance Mode: a blurred
    /// shadow is a large tessellated mesh).
    pub fn shadow(&self, offset_y: i8, blur: u8) -> Shadow {
        if self.lite {
            return Shadow::NONE;
        }
        Shadow {
            offset: [0, offset_y],
            blur,
            spread: 0,
            color: Color32::from_black_alpha(if self.is_light { 34 } else { 130 }),
        }
    }

    /// One-pixel highlight along the top edge of raised surfaces (cards,
    /// buttons): the light catching the edge. Subtle on purpose; none in
    /// Performance Mode.
    pub fn surface_highlight(&self) -> Color32 {
        if self.lite {
            Color32::TRANSPARENT
        } else if self.is_light {
            Color32::from_white_alpha(200)
        } else {
            mix(self.card, self.text, 0.07)
        }
    }

    /// Raised surfaces on the sheet (metric cards, row groups). Dark themes:
    /// a filled step between the card and elevated colours, enough to stand
    /// apart from the sheet without an outline. Light themes: white on white,
    /// set apart by its hairline and shadow ([`Theme::raised_stroke`]).
    pub fn raised(&self) -> Color32 {
        if self.is_light {
            self.card
        } else {
            mix(self.card, self.elevated, 0.7)
        }
    }

    /// Outline of a raised surface: none on dark themes (the fill sets it
    /// apart), the hairline on light themes (white on white needs it).
    pub fn raised_stroke(&self) -> Stroke {
        if self.is_light {
            Stroke::new(1.0_f32, self.separator())
        } else {
            Stroke::NONE
        }
    }

    /// Shadow under raised surfaces: barely there, none in Performance Mode.
    pub fn raised_shadow(&self) -> Shadow {
        if self.lite {
            return Shadow::NONE;
        }
        Shadow {
            offset: [0, 1],
            blur: 4,
            spread: 0,
            color: Color32::from_black_alpha(if self.is_light { 14 } else { 60 }),
        }
    }

    /// Soft drop shadow under the content sheet.
    pub fn card_shadow(&self) -> Shadow {
        if self.lite {
            return Shadow::NONE;
        }
        Shadow {
            offset: [0, 1],
            blur: 6,
            spread: 0,
            color: Color32::from_black_alpha(if self.is_light { 18 } else { 90 }),
        }
    }

    /// Accent-tinted fill for selected navigation and selected rows.
    pub fn accent_soft(&self, base: Color32) -> Color32 {
        mix(base, self.accent, if self.is_light { 0.10 } else { 0.13 })
    }

    /// Accent wash behind page headers (premultiplied; fades out downwards).
    pub fn header_wash(&self) -> Color32 {
        self.accent.gamma_multiply(if self.is_light { 0.07 } else { 0.06 })
    }

    /// Fill of the close button on hover (Windows-style red) and its glyph colour.
    pub fn close_hover(&self) -> (Color32, Color32) {
        (rgb(0xC4, 0x2B, 0x1C), Color32::WHITE)
    }

    /// Tint for the off-white logo art. Identity on dark themes; on Light the
    /// art would be invisible, so it is drawn in the text colour.
    pub fn logo_tint(&self) -> Color32 {
        if self.is_light {
            self.text
        } else {
            Color32::WHITE
        }
    }
}

/// Black or white, whichever contrasts more with `bg`.
pub fn on_color(bg: Color32) -> Color32 {
    // Pure black/white guarantee >= 4.58:1 for any background.
    let black = Color32::BLACK;
    let white = Color32::WHITE;
    if contrast_ratio(black, bg) >= contrast_ratio(white, bg) {
        black
    } else {
        white
    }
}

/// Linear interpolation in sRGB space (good enough for UI tints).
/// `c` with opacity `a` (0..=1), as a premultiplied colour.
pub fn with_alpha(c: Color32, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (a.clamp(0.0, 1.0) * 255.0).round() as u8)
}

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

/// WCAG relative luminance.
pub fn luminance(c: Color32) -> f64 {
    let ch = |v: u8| {
        let s = v as f64 / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * ch(c.r()) + 0.7152 * ch(c.g()) + 0.0722 * ch(c.b())
}

/// WCAG contrast ratio (1.0 ..= 21.0).
pub fn contrast_ratio(a: Color32, b: Color32) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Parse "#RRGGBB" or "RRGGBB".
pub fn parse_hex(s: &str) -> Option<Color32> {
    let s = s.trim();
    let s = s.strip_prefix('#').unwrap_or(s);
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    Some(Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

pub fn to_hex(c: Color32) -> String {
    format!("#{:02X}{:02X}{:02X}", c.r(), c.g(), c.b())
}

/// Name of the semibold font family (titles, headings, buttons).
pub const SEMIBOLD: &str = "semibold";

/// Semibold font of `size` points (falls back to regular if Segoe UI Semibold is missing).
pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

/// Segoe UI from Windows (Regular and Semibold), the same faces Warden's setup
/// uses. Read once at start-up; egui's built-in font stays as the fallback for
/// glyphs Segoe UI lacks and if the files are missing.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let dir = std::env::var_os("WINDIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"))
        .join("Fonts");
    let fallback = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let mut add = |key: &str, files: &[&str]| -> Option<String> {
        let bytes = files.iter().find_map(|f| std::fs::read(dir.join(f)).ok())?;
        fonts.font_data.insert(key.to_owned(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
        Some(key.to_owned())
    };
    let regular = add("segoe", &["segoeui.ttf"]);
    let semibold = add("segoe-sb", &["seguisb.ttf", "segoeuib.ttf"]);
    let family = |first: &[&Option<String>]| -> Vec<String> {
        let mut v: Vec<String> = first.iter().filter_map(|k| (*k).clone()).collect();
        v.extend(fallback.iter().cloned());
        v
    };
    fonts.families.insert(FontFamily::Proportional, family(&[&regular]));
    fonts.families.insert(FontFamily::Name(SEMIBOLD.into()), family(&[&semibold, &regular]));
    ctx.set_fonts(fonts);
}

/// Install fonts sizes, spacing and visuals for `t` into the egui context.
pub fn apply(t: &Theme, ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();

    style.text_styles = [
        (TextStyle::Heading, semibold(tokens::DISPLAY)),
        (TextStyle::Body, FontId::new(tokens::BODY, FontFamily::Proportional)),
        (TextStyle::Button, FontId::new(tokens::BUTTON, FontFamily::Proportional)),
        (TextStyle::Small, FontId::new(tokens::CAPTION, FontFamily::Proportional)),
        (TextStyle::Monospace, FontId::new(13.0, FontFamily::Monospace)),
    ]
    .into();
    // egui's own animations (collapsing sections, scrolling to a target)
    // follow Motion and Performance Mode like Warden's.
    let motion = super::switch::animations_enabled() && !t.lite;
    style.animation_time = if motion { 1.0 / 12.0 } else { 0.0 };
    style.scroll_animation =
        if motion { egui::style::ScrollAnimation::default() } else { egui::style::ScrollAnimation::none() };

    style.spacing.item_spacing = vec2(8.0, 8.0);
    style.spacing.button_padding = vec2(12.0, 4.0);
    style.spacing.interact_size.y = 26.0;
    style.spacing.window_margin = Margin::same(16);
    style.spacing.menu_margin = Margin::same(6);
    style.spacing.combo_height = 260.0;
    // Floating scroll bars stay thin and appear on hover, but keep a lane of
    // their own: by default (0) they sit on top of right-aligned controls.
    style.spacing.scroll.floating_allocated_width = 14.0;

    let mut v = if t.is_light { egui::Visuals::light() } else { egui::Visuals::dark() };
    v.dark_mode = !t.is_light;
    v.override_text_color = None;
    v.panel_fill = t.base();
    v.window_fill = t.floating_glass();
    v.window_stroke = Stroke::new(1.0_f32, t.border);
    v.window_corner_radius = CornerRadius::same(tokens::R_DIALOG);
    v.window_highlight_topmost = false;
    v.menu_corner_radius = CornerRadius::same(tokens::R_PANEL);
    v.extreme_bg_color = t.well();
    v.faint_bg_color = mix(t.sheet_solid(), t.text, if t.is_light { 0.035 } else { 0.04 });
    v.code_bg_color = t.elevated;
    v.hyperlink_color = t.accent_ink;
    v.warn_fg_color = t.warning;
    v.error_fg_color = t.danger;
    v.selection.bg_fill = mix(t.card, t.accent, 0.32);
    v.selection.stroke = Stroke::new(1.0_f32, if t.is_light { t.text } else { mix(t.text, t.accent, 0.35) });
    v.popup_shadow = t.shadow(6, 18);
    v.window_shadow = t.shadow(8, 28);
    v.text_cursor.stroke = Stroke::new(2.0_f32, t.accent_ink);
    v.interact_cursor = None;
    v.striped = false;
    v.slider_trailing_fill = true;

    let r = CornerRadius::same(tokens::R_CONTROL);
    let hover_fill = mix(t.elevated, t.text, 0.06);
    let active_fill = mix(t.elevated, t.text, 0.11);

    let w = &mut v.widgets;
    w.noninteractive.bg_fill = t.card;
    w.noninteractive.weak_bg_fill = t.card;
    w.noninteractive.bg_stroke = Stroke::new(1.0_f32, t.border);
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, t.text);
    w.noninteractive.corner_radius = r;
    w.noninteractive.expansion = 0.0;

    w.inactive.bg_fill = t.elevated;
    w.inactive.weak_bg_fill = t.elevated;
    w.inactive.bg_stroke = Stroke::new(1.0_f32, t.control_border());
    w.inactive.fg_stroke = Stroke::new(1.0_f32, t.text);
    w.inactive.corner_radius = r;
    w.inactive.expansion = 0.0;

    w.hovered.bg_fill = hover_fill;
    w.hovered.weak_bg_fill = hover_fill;
    w.hovered.bg_stroke = Stroke::new(1.0_f32, mix(t.control_border(), t.text, 0.25));
    w.hovered.fg_stroke = Stroke::new(1.5_f32, t.text);
    w.hovered.corner_radius = r;
    w.hovered.expansion = 0.0;

    w.active.bg_fill = active_fill;
    w.active.weak_bg_fill = active_fill;
    w.active.bg_stroke = Stroke::new(1.0_f32, t.accent_ink);
    w.active.fg_stroke = Stroke::new(1.5_f32, t.text);
    w.active.corner_radius = r;
    w.active.expansion = 0.0;

    w.open.bg_fill = hover_fill;
    w.open.weak_bg_fill = hover_fill;
    w.open.bg_stroke = Stroke::new(1.0_f32, t.border);
    w.open.fg_stroke = Stroke::new(1.0_f32, t.text);
    w.open.corner_radius = r;
    w.open.expansion = 0.0;

    style.visuals = v;
    ctx.set_style(style);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_hex_valid() {
        assert_eq!(parse_hex("#EDEBE3"), Some(rgb(0xED, 0xEB, 0xE3)));
        assert_eq!(parse_hex("35d6a0"), Some(rgb(0x35, 0xD6, 0xA0)));
        assert_eq!(parse_hex("  #000000 "), Some(rgb(0, 0, 0)));
        assert_eq!(to_hex(rgb(0x64, 0x95, 0xFF)), "#6495FF");
    }

    #[test]
    fn parse_hex_invalid() {
        for s in ["", "#", "#FFF", "FFFFF", "#GGGGGG", "#1234567", "##123456", "12 456", "+12345"] {
            assert_eq!(parse_hex(s), None, "{s:?} should be rejected");
        }
    }

    #[test]
    fn theme_id_round_trip() {
        for id in ThemeId::ALL {
            assert_eq!(ThemeId::from_str(id.as_str()), Some(id));
        }
        assert_eq!(ThemeId::from_str("nope"), None);
    }

    #[test]
    fn builtin_themes_are_accessible() {
        for id in ThemeId::ALL {
            let t = Theme::build(id, None);
            let min_text = if t.is_light { 4.5 } else { 7.0 };
            let c = contrast_ratio(t.text, t.bg);
            assert!(c >= min_text, "{}: text/bg contrast {c:.2}", t.name);
            let c = contrast_ratio(t.text, t.card);
            assert!(c >= min_text, "{}: text/card contrast {c:.2}", t.name);
            let c = contrast_ratio(t.text_muted, t.card);
            assert!(c >= 4.5, "{}: muted/card contrast {c:.2}", t.name);
            let c = contrast_ratio(t.on_accent, t.accent);
            assert!(c >= 4.5, "{}: on_accent/accent contrast {c:.2}", t.name);
            for (name, s) in [("success", t.success), ("warning", t.warning), ("danger", t.danger)] {
                let c = contrast_ratio(s, t.card);
                assert!(c >= 3.0, "{}: {name}/card contrast {c:.2}", t.name);
            }
        }
    }

    #[test]
    fn composition_layers_stay_opaque_unless_composited() {
        for id in ThemeId::ALL {
            let mut t = Theme::build(id, None).with_glass(true);
            // Without a native backdrop / frost the base and floating fills are solid.
            assert_eq!(t.base_fill().a(), 255, "{id:?} base");
            assert_eq!(t.floating_glass().a(), 255, "{id:?} floating");
            t.see_through = true;
            t.frosted = true;
            let a = t.base_fill().a();
            assert!((120..=180).contains(&a), "{id:?} base over backdrop {a}");
            // Content sheet stays mostly crisp over the backdrop.
            assert!(t.sheet().a() >= 230, "{id:?} sheet {}", t.sheet().a());
            let f = t.floating_glass().a();
            assert!((185..=215).contains(&f), "{id:?} floating {f}");
        }
    }

    #[test]
    fn layers_are_readable_and_distinct_with_and_without_glass() {
        for id in ThemeId::ALL {
            for glass in [true, false] {
                let t = Theme::build(id, None).with_glass(glass);
                let min_text = if t.is_light { 4.5 } else { 7.0 };
                for (what, bg) in [("sheet", t.sheet_solid()), ("base", t.base()), ("well", t.well())] {
                    let c = contrast_ratio(t.text, bg);
                    assert!(c >= min_text, "{} glass={glass}: text/{what} {c:.2}", t.name);
                    let c = contrast_ratio(t.text_muted, bg);
                    assert!(c >= 4.5, "{} glass={glass}: muted/{what} {c:.2}", t.name);
                }
                for (name, s) in [("success", t.success), ("warning", t.warning), ("danger", t.danger)] {
                    let c = contrast_ratio(s, t.sheet_solid());
                    assert!(c >= 3.0, "{} glass={glass}: {name}/sheet {c:.2}", t.name);
                }
                // Hairlines must stay visible on the sheet.
                let c = contrast_ratio(t.separator(), t.sheet_solid());
                assert!(c >= 1.15, "{} glass={glass}: separator {c:.2}", t.name);
                assert_ne!(t.sheet_solid(), t.base(), "{}: sheet and base are distinct layers", t.name);
            }
            assert!(Theme::build(id, None).sheet().a() < 255, "glass sheet is translucent");
            assert_eq!(Theme::build(id, None).with_glass(false).sheet().a(), 255, "opaque sheet");
        }
    }

    #[test]
    fn accent_presets_have_readable_on_accent() {
        for id in ThemeId::ALL {
            for (name, accent) in ACCENT_PRESETS {
                let t = Theme::build(id, Some(accent));
                let c = contrast_ratio(t.on_accent, t.accent);
                assert!(c >= 4.5, "{} / {name}: on_accent contrast {c:.2}", t.name);
            }
        }
    }

    #[test]
    fn accent_ink_is_visible_on_every_surface() {
        for id in ThemeId::ALL {
            let mut accents: Vec<Option<Color32>> = ACCENT_PRESETS.iter().map(|(_, c)| Some(*c)).collect();
            accents.push(None);
            for a in accents {
                for glass in [true, false] {
                    let t = Theme::build(id, a).with_glass(glass);
                    for (what, bg) in [("sheet", t.sheet_solid()), ("card", t.card), ("base", t.base())] {
                        let c = contrast_ratio(t.accent_ink, bg);
                        // Text (links, accent pills), not only a line: 4.5:1.
                        assert!(c >= 4.5, "{} {a:?} glass={glass}: accent_ink/{what} {c:.2}", t.name);
                    }
                    assert_eq!(t.graph_primary, t.accent_ink);
                }
            }
        }
    }

    /// Badge, tonal-button and danger-button labels are 12 to 13.5 pt text on
    /// a tint of their own colour: WCAG's 4.5:1 for normal text.
    #[test]
    fn tinted_labels_are_readable() {
        for id in ThemeId::ALL {
            let t = Theme::build(id, None);
            for (name, c) in [("success", t.success), ("warning", t.warning), ("info", t.info), ("danger", t.danger)] {
                let k = contrast_ratio(c, t.tint(c));
                assert!(k >= 4.5, "{}: {name} badge {k:.2}", t.name);
            }
            let sheet = t.sheet_solid();
            for (what, bg) in [
                ("tonal button", mix(sheet, t.accent, if t.is_light { 0.12 } else { 0.16 })),
                ("accent pill", mix(sheet, t.accent, if t.is_light { 0.14 } else { 0.18 })),
            ] {
                let k = contrast_ratio(t.accent_ink, bg);
                assert!(k >= 4.5, "{}: {what} {k:.2}", t.name);
            }
        }
    }

    /// Raised cards are filled, not outlined, on dark themes, and status
    /// marks are a dot and the word in its own colour on them: text stays
    /// readable on the fill, and the fill stands apart from the sheet.
    #[test]
    fn raised_cards_and_status_words_are_readable() {
        for id in ThemeId::ALL {
            for glass in [true, false] {
                let t = Theme::build(id, None).with_glass(glass);
                let bg = t.raised();
                let min_text = if t.is_light { 4.5 } else { 7.0 };
                let c = contrast_ratio(t.text, bg);
                assert!(c >= min_text, "{} glass={glass}: text/raised {c:.2}", t.name);
                let c = contrast_ratio(t.text_muted, bg);
                assert!(c >= 4.5, "{} glass={glass}: muted/raised {c:.2}", t.name);
                for (name, s) in
                    [("success", t.success), ("warning", t.warning), ("info", t.info), ("danger", t.danger)]
                {
                    for (what, under) in [("raised", bg), ("sheet", t.sheet_solid())] {
                        let k = contrast_ratio(s, under);
                        assert!(k >= 4.5, "{} glass={glass}: {name} word on {what} {k:.2}", t.name);
                    }
                }
                if t.is_light {
                    assert_ne!(t.raised_stroke(), Stroke::NONE, "{}: white on white keeps its hairline", t.name);
                } else {
                    assert_eq!(t.raised_stroke(), Stroke::NONE);
                    let k = contrast_ratio(bg, t.sheet_solid());
                    assert!(k >= 1.08, "{} glass={glass}: raised fill vs sheet {k:.2}", t.name);
                }
            }
        }
    }

    #[test]
    fn performance_mode_drops_glass_and_depth_but_keeps_colours() {
        for id in ThemeId::ALL {
            let normal = Theme::build(id, None).with_glass(true);
            let lite = Theme::build(id, None).with_lite(true).with_glass(true);
            assert!(!lite.glass, "{id:?}: glass can't be turned on in Performance Mode");
            assert_eq!(lite.shadow(8, 28), Shadow::NONE);
            assert_eq!(lite.card_shadow(), Shadow::NONE);
            assert_eq!(lite.surface_highlight(), Color32::TRANSPARENT);
            assert_eq!(lite.sheet().a(), 255, "solid sheet");
            assert_eq!((lite.text, lite.accent, lite.card), (normal.text, normal.accent, normal.card));
        }
    }

    #[test]
    fn theme_ids_are_unique_and_07_ids_are_kept() {
        let ids: std::collections::HashSet<_> = ThemeId::ALL.iter().map(|t| t.as_str()).collect();
        assert_eq!(ids.len(), ThemeId::ALL.len());
        for old in ["oled", "midnight", "forest", "amethyst", "ember", "light"] {
            assert!(ids.contains(old), "{old} must keep loading");
        }
    }

    #[test]
    fn light_control_outlines_are_darker_and_dark_themes_are_unchanged() {
        for id in ThemeId::ALL {
            let t = Theme::build(id, None);
            if !matches!(id, ThemeId::Light | ThemeId::Paper) {
                assert_eq!(t.control_border(), t.border, "{id:?}");
                continue;
            }
            let on = |bg: Color32| contrast_ratio(t.control_border(), bg);
            // Before 0.9.0: about 1.4 on a card. Now WCAG's 3:1 for UI
            // components on cards and the sheet, and close to it on the page.
            assert!(on(t.card) >= 3.0 && on(t.sheet_solid()) >= 3.0, "{id:?} {} {}", on(t.card), on(t.sheet_solid()));
            assert!(on(t.bg) >= 2.7, "{id:?} {}", on(t.bg));
            // Card frames keep the light border, so the themes stay light.
            assert_ne!(t.control_border(), t.border, "{id:?}");
            // Modest: still well short of the text colours.
            assert!(on(t.card) < contrast_ratio(t.text_muted, t.card), "{id:?}");
        }
    }

    #[test]
    fn contrast_extremes() {
        assert!((contrast_ratio(Color32::BLACK, Color32::WHITE) - 21.0).abs() < 0.01);
        assert!((contrast_ratio(Color32::WHITE, Color32::WHITE) - 1.0).abs() < 1e-9);
    }
}
