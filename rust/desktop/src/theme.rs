//! Editorial Indigo theme built on [`rune_kit::Kit`] and `rune-kit` controls,
//! shared across every Bindery desktop screen.

use crate::State;
use rune::{
    Color, El, Icon, ScrollSpec, TextEdit, Tx, col, row, text,
    tok::{TextStyle, type_},
};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonMetrics, ButtonVariant, BySize, CheckboxColors, ControlSize,
    DateValue, Divider, FieldMetrics, Kit, Loader, PaletteFocus, PaletteSeed, ScrollBar,
    SegmentedControl, SegmentedMetrics, StateColors, Switch, TextArea, TextAreaMetrics, TextInput,
};
use std::sync::OnceLock;

/// Warning triangle glyph for destructive confirmation cards.
pub static WARNING_ICON: Icon = Icon {
    name: "bindery-warning",
    view: 16.0,
    body: r#"<path d="M8 2.25L14.25 13.25H1.75L8 2.25Z" stroke="currentColor" stroke-width="1.25" stroke-linejoin="round"/><path d="M8 6.25V9.5M8 11.4V11.6" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
};

/// Information circle glyph for neutral confirmation and notice cards.
pub static INFO_ICON: Icon = Icon {
    name: "bindery-info",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="6" stroke="currentColor" stroke-width="1.25"/><path d="M8 7.25V11.25M8 4.8V5" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
};

/// Convert an sRGB channel (`0..=255`) into linear sRGB for Rune's [`Color`].
#[inline]
fn srgb_channel(byte: u8) -> f32 {
    let c = f32::from(byte) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Construct a Rune linear-sRGB [`Color`] from a hex color (`0xRRGGBB`).
#[inline]
pub fn hex(rgb: u32) -> Color {
    Color {
        r: srgb_channel(((rgb >> 16) & 0xFF) as u8),
        g: srgb_channel(((rgb >> 8) & 0xFF) as u8),
        b: srgb_channel((rgb & 0xFF) as u8),
        a: 1.0,
    }
}

/// Complete tonal color scheme (Editorial Indigo seed `#3B5BA9`).
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub dark: bool,
    pub surface: Color,
    pub surface_container_lowest: Color,
    pub surface_container_low: Color,
    pub surface_container: Color,
    pub surface_container_high: Color,
    pub surface_container_highest: Color,
    pub on_surface: Color,
    pub on_surface_variant: Color,
    pub outline: Color,
    pub outline_variant: Color,
    pub primary: Color,
    pub on_primary: Color,
    pub primary_container: Color,
    pub on_primary_container: Color,
    pub secondary_container: Color,
    pub on_secondary_container: Color,
    pub tertiary_container: Color,
    pub on_tertiary_container: Color,
    pub error: Color,
    pub on_error: Color,
    pub error_container: Color,
    pub on_error_container: Color,
    pub success_container: Color,
    pub on_success_container: Color,
    pub shadow: Color,
}

pub fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            dark: true,
            surface: hex(0x121318),
            surface_container_lowest: hex(0x0D0E13),
            surface_container_low: hex(0x1A1B21),
            surface_container: hex(0x1E1F26),
            surface_container_high: hex(0x282A31),
            surface_container_highest: hex(0x33353D),
            on_surface: hex(0xE3E2E9),
            on_surface_variant: hex(0xC6C5D0),
            outline: hex(0x90909A),
            outline_variant: hex(0x45464F),
            primary: hex(0xB2C5FF),
            on_primary: hex(0x002B73),
            primary_container: hex(0x21428F),
            on_primary_container: hex(0xDAE2FF),
            secondary_container: hex(0x3E4659),
            on_secondary_container: hex(0xDDE2F9),
            tertiary_container: hex(0x553F5D),
            on_tertiary_container: hex(0xF7D8FF),
            error: hex(0xFFB4AB),
            on_error: hex(0x690005),
            error_container: hex(0x93000A),
            on_error_container: hex(0xFFDAD6),
            success_container: hex(0x00522A),
            on_success_container: hex(0xC8F2D3),
            shadow: Color::BLACK.alpha(0.32),
        }
    } else {
        Palette {
            dark: false,
            surface: hex(0xFAF9FD),
            surface_container_lowest: hex(0xFFFFFF),
            surface_container_low: hex(0xF4F3FA),
            surface_container: hex(0xEEEDF4),
            surface_container_high: hex(0xE8E7EF),
            surface_container_highest: hex(0xE2E1EA),
            on_surface: hex(0x1A1B21),
            on_surface_variant: hex(0x45464F),
            outline: hex(0x767680),
            outline_variant: hex(0xC6C5D0),
            primary: hex(0x3B5BA9),
            on_primary: hex(0xFFFFFF),
            primary_container: hex(0xDAE2FF),
            on_primary_container: hex(0x001946),
            secondary_container: hex(0xDDE2F9),
            on_secondary_container: hex(0x141B2C),
            tertiary_container: hex(0xF7D8FF),
            on_tertiary_container: hex(0x27132F),
            error: hex(0xBA1A1A),
            on_error: hex(0xFFFFFF),
            error_container: hex(0xFFDAD6),
            on_error_container: hex(0x410002),
            success_container: hex(0xC8F2D3),
            on_success_container: hex(0x00210E),
            shadow: Color::BLACK.alpha(0.08),
        }
    }
}

struct CachedKits {
    base: Kit,
    tonal: Kit,
    danger_tonal: Kit,
    danger_solid: Kit,
    badge_neutral: Kit,
    badge_primary: Kit,
    badge_success: Kit,
    badge_error: Kit,
    badge_tertiary: Kit,
}

fn with_accent_pair(base: &Kit, bg: Color, fg: Color) -> Kit {
    let mut k = base.clone();
    k.c.bg_accent = bg;
    k.c.text_contrast = fg;
    k
}

fn build_kits(dark: bool) -> CachedKits {
    let p = palette(dark);
    let mut base = Kit::from_palette_focus(
        PaletteSeed {
            bg: p.surface,
            fg: p.on_surface,
            accent: p.primary,
        },
        PaletteFocus::Accent,
    );
    base.c.page = p.surface;
    base.c.bg_base = p.surface_container_lowest;
    base.c.bg_deep = p.surface;
    base.c.layer_01 = p.surface_container_low;
    base.c.layer_02 = p.surface_container;
    base.c.layer_03 = p.surface_container_high;
    base.c.layer_04 = p.surface_container_highest;
    base.c.bg_contrast = p.primary;
    base.c.text_contrast = p.on_primary;
    base.c.icon_contrast = p.on_primary;
    base.c.bg_accent = p.primary;
    base.c.bg_button_neutral = p.secondary_container;
    base.c.text_base = p.on_surface;
    base.c.text_muted = p.on_surface_variant;
    base.c.text_faint = p.on_surface_variant;
    base.c.text_accent = p.primary;
    base.c.icon_base = p.on_surface;
    base.c.icon_muted = p.on_surface_variant;
    base.c.icon_weaker = p.on_surface_variant;
    base.c.icon_accent = p.primary;
    base.c.border_base = p.outline_variant;
    base.c.border_muted = p.outline_variant;
    base.c.border_strong = p.outline;
    base.c.border_focus = p.primary;
    base.c.surface_base = p.surface_container_lowest;
    base.c.surface_raised = p.surface_container_low;
    base.c.surface_raised_base = p.surface_container_low;
    base.c.surface_hover = p.surface_container_high;
    base.c.border_weak = p.outline_variant;
    base.c.border_hover = p.outline;
    base.c.std_text = p.on_surface;
    base.c.std_icon = p.on_surface;
    base.c.danger = StateColors {
        bg: p.error_container,
        fg: p.on_error_container,
        border: p.error.alpha(0.35),
        icon: p.error,
    };
    base.c.success = StateColors {
        bg: p.success_container,
        fg: p.on_success_container,
        border: p.on_success_container.alpha(0.25),
        icon: p.on_success_container,
    };
    base.c.scrim = Color::BLACK.alpha(if p.dark { 0.62 } else { 0.48 });
    base.elevation = base.elevation.with_input(vec![rune::Shadow {
        spread: 1.0,
        color: p.outline,
        inset: true,
        ..Default::default()
    }]);

    base.metrics.checkbox = Some(CheckboxColors {
        fill: p.primary,
        border: p.primary,
        mark: p.on_primary,
    });
    let bm = |height, padding_x, radius, icon| ButtonMetrics {
        height,
        padding_x,
        radius,
        icon,
    };
    base.metrics.button = Some(BySize {
        mini: bm(24.0, 8.0, 6.0, 12.0),
        small: bm(28.0, 10.0, 8.0, 14.0),
        regular: bm(32.0, 11.0, 8.0, 16.0),
        large: bm(34.0, 12.0, 10.0, 16.0),
        extra_large: bm(36.0, 16.0, 18.0, 16.0),
    });
    base.metrics.field = Some(FieldMetrics {
        height: 38.0,
        large_height: 38.0,
        padding_x: 12.0,
        radius: 10.0,
        focus_width: 1.5,
        focus_offset: -1.5,
    });
    base.metrics.text_area = Some(TextAreaMetrics {
        style: type_::BODY,
        padding: 10.0,
    });
    base.metrics.text_area_min_height = Some(76.0);
    base.metrics.segmented = Some(SegmentedMetrics {
        height: 34.0,
        padding_x: 12.0,
        radius: 10.0,
        inset: 3.0,
        gap: 2.0,
    });
    base.metrics.disclosure_header_height = Some(30.0);

    let mut tonal = base.clone();
    tonal.c.text_base = p.on_secondary_container;

    let mut danger_tonal = base.clone();
    danger_tonal.c.bg_button_neutral = p.error_container;
    danger_tonal.c.danger.fg = p.on_error_container;

    let mut danger_solid = base.clone();
    danger_solid.c.bg_contrast = p.error;
    danger_solid.c.text_contrast = p.on_error;
    danger_solid.c.icon_contrast = p.on_error;

    let badge_neutral = with_accent_pair(&base, p.secondary_container, p.on_secondary_container);
    let badge_primary = with_accent_pair(&base, p.primary_container, p.on_primary_container);
    let badge_success = with_accent_pair(&base, p.success_container, p.on_success_container);
    let badge_error = with_accent_pair(&base, p.error_container, p.on_error_container);
    let badge_tertiary = with_accent_pair(&base, p.tertiary_container, p.on_tertiary_container);

    CachedKits {
        base,
        tonal,
        danger_tonal,
        danger_solid,
        badge_neutral,
        badge_primary,
        badge_success,
        badge_error,
        badge_tertiary,
    }
}

fn cached_kits(dark: bool) -> &'static CachedKits {
    static LIGHT: OnceLock<CachedKits> = OnceLock::new();
    static DARK: OnceLock<CachedKits> = OnceLock::new();
    if dark {
        DARK.get_or_init(|| build_kits(true))
    } else {
        LIGHT.get_or_init(|| build_kits(false))
    }
}

/// Borrow the cached [`rune_kit::Kit`] aligned with Bindery's Editorial Indigo palette `p`.
pub fn kit_ref(p: Palette) -> &'static Kit {
    &cached_kits(p.dark).base
}

/// Borrow the cached tonal [`rune_kit::Kit`] for medium-emphasis neutral buttons.
pub(crate) fn tonal_kit_ref(p: Palette) -> &'static Kit {
    &cached_kits(p.dark).tonal
}

pub fn display(value: impl Into<String>, p: Palette) -> El {
    text(value.into())
        .font(TextStyle::new(28., 650.))
        .color(p.on_surface)
}

pub fn headline(value: impl Into<String>, p: Palette) -> El {
    text(value.into())
        .font(TextStyle::new(22., 620.))
        .color(p.on_surface)
}

pub fn heading(value: impl Into<String>, size: f32, p: Palette) -> El {
    text(value.into())
        .font(TextStyle::new(size, 620.))
        .color(p.on_surface)
}

pub fn title_sm(value: impl Into<String>, p: Palette) -> El {
    text(value.into())
        .font(TextStyle::new(14.5, 600.))
        .color(p.on_surface)
}

pub fn section(value: &str, p: Palette) -> El {
    text(value.to_uppercase())
        .font(TextStyle::new(11., 680.))
        .color(p.on_surface_variant)
}

pub fn field_label(value: &str, p: Palette) -> El {
    text(value.to_string())
        .font(TextStyle::new(12.5, 580.))
        .color(p.on_surface_variant)
}

pub fn muted(value: impl Into<String>, p: Palette) -> El {
    text(value.into())
        .font(type_::BODY)
        .color(p.on_surface_variant)
        .wrap()
}

/// Format a count with proper singular/plural noun.
pub(crate) fn plural(n: usize, singular: &str, plural_word: &str) -> String {
    format!("{n} {}", if n == 1 { singular } else { plural_word })
}

/// Sanitize an arbitrary string for safe use as a Rune element key segment (no `/` or spaces).
pub fn key_slug(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else {
            out.push('-');
        }
    }
    if out.is_empty() { "item".into() } else { out }
}

/// Edge-to-edge native desktop top bar with subtle hairline bottom divider.
pub fn top_bar(content: El, p: Palette) -> El {
    col()
        .w_full()
        .fill(p.surface_container_low)
        .child(
            row()
                .w_full()
                .h(56.)
                .px(20.)
                .center_y()
                .gap(10.)
                .child(content),
        )
        .child(Divider::horizontal().build(kit_ref(p)))
}

/// Clean elevated content surface (e.g., data table or primary pane).
pub fn surface_card(p: Palette) -> El {
    col()
        .w_full()
        .radius(14.)
        .fill(p.surface_container_lowest)
        .border(1., p.outline_variant)
}

/// Semantic badge tones backed directly by [`rune_kit::Badge`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadgeTone {
    Neutral,
    Subtle,
    Accent,
    Primary,
    Success,
    Error,
    Tertiary,
}

/// Status pill backed directly by [`rune_kit::Badge`].
pub fn badge(label: impl Into<String>, tone: BadgeTone, p: Palette) -> El {
    let kits = cached_kits(p.dark);
    let (kit, variant) = match tone {
        BadgeTone::Neutral => (&kits.badge_neutral, BadgeVariant::Accent),
        BadgeTone::Subtle => (&kits.base, BadgeVariant::Subtle),
        BadgeTone::Accent => (&kits.base, BadgeVariant::Accent),
        BadgeTone::Primary => (&kits.badge_primary, BadgeVariant::Accent),
        BadgeTone::Success => (&kits.badge_success, BadgeVariant::Accent),
        BadgeTone::Error => (&kits.badge_error, BadgeVariant::Accent),
        BadgeTone::Tertiary => (&kits.badge_tertiary, BadgeVariant::Accent),
    };
    Badge::new(label).standard().variant(variant).build(kit)
}

pub fn card(p: Palette) -> El {
    col()
        .w_full()
        .padding(16.)
        .gap(10.)
        .radius(14.)
        .fill(p.surface_container_low)
        .border(1., p.outline_variant)
}

pub fn elevated_card(p: Palette) -> El {
    col()
        .padding(18.)
        .gap(10.)
        .radius(16.)
        .fill(p.surface_container)
        .border(1., p.outline_variant)
        .shadow(2., 8., p.shadow)
}

/// Primary Filled Button backed by [`rune_kit::Button`] (`ButtonVariant::Contrast`).
pub fn filled_button(
    key: &str,
    label: &str,
    p: Palette,
    enabled: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    Button::new(label)
        .variant(ButtonVariant::Contrast)
        .control_size(ControlSize::Large)
        .disabled(!enabled)
        .on_press_tx(action)
        .build(kit_ref(p))
        .key(key.to_owned())
}

/// Medium-emphasis Tonal Button backed by [`rune_kit::Button`] (`ButtonVariant::Neutral`).
pub fn tonal_button(
    key: &str,
    label: &str,
    p: Palette,
    enabled: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    Button::new(label)
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Large)
        .disabled(!enabled)
        .on_press_tx(action)
        .build(&cached_kits(p.dark).tonal)
        .key(key.to_owned())
}

/// Standard Outlined Button backed by [`rune_kit::Button`] (`ButtonVariant::Outline`).
pub fn button(
    key: &str,
    label: &str,
    p: Palette,
    enabled: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    Button::new(label)
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Large)
        .disabled(!enabled)
        .on_press_tx(action)
        .build(kit_ref(p))
        .key(key.to_owned())
}

/// Destructive / Error Button backed directly by [`rune_kit::Button`].
/// `solid = true` uses solid `error` for final irreversible confirmation;
/// `solid = false` uses tonal `error_container` for initial destructive actions.
pub fn danger_button(
    key: &str,
    label: &str,
    p: Palette,
    enabled: bool,
    solid: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let kits = cached_kits(p.dark);
    let (k, variant, size) = if solid {
        (
            &kits.danger_solid,
            ButtonVariant::Contrast,
            ControlSize::Large,
        )
    } else {
        (
            &kits.danger_tonal,
            ButtonVariant::Danger,
            ControlSize::Large,
        )
    };
    Button::new(label)
        .variant(variant)
        .control_size(size)
        .disabled(!enabled)
        .on_press_tx(action)
        .build(k)
        .key(key.to_owned())
}

/// Accessible toggle switch backed by [`rune_kit::Switch`].
pub fn switch_control(
    key: impl Into<String>,
    label: impl Into<String>,
    checked: bool,
    p: Palette,
    enabled: bool,
    on_toggle: impl Fn(&mut State) + 'static,
) -> El {
    Switch::new(checked)
        .label(label)
        .disabled(!enabled)
        .on_toggle(on_toggle)
        .build(kit_ref(p))
        .key(key.into())
}

/// Parse a Calibre/ISO date (`YYYY-MM-DD…`, `YYYY-MM`, or `YYYY`) into a [`rune_kit::DateValue`].
pub fn parse_date_value(raw: &str) -> Option<DateValue> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "0101" || trimmed.starts_with("0101-") {
        return None;
    }
    if let Some(prefix) = trimmed.get(..10)
        && let Some(date) = DateValue::parse(prefix)
    {
        return Some(date);
    }
    if trimmed.len() == 7
        && trimmed.as_bytes()[4] == b'-'
        && let Some(date) = DateValue::parse(&format!("{trimmed}-01"))
    {
        return Some(date);
    }
    if trimmed.len() == 4 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return DateValue::parse(&format!("{trimmed}-01-01"));
    }
    None
}

/// Local calendar date for highlighting "today" in [`rune_kit::DateField`].
pub fn local_today_date() -> Option<DateValue> {
    parse_date_value(&bindery_catalogue::local_today())
}

struct SegmentedSpec<'a> {
    key: String,
    label: String,
    options: &'a [&'a str],
    selected: usize,
    as_tabs: bool,
    p: Palette,
    enabled: bool,
}

fn segmented_choice(
    spec: SegmentedSpec<'_>,
    on_pick: impl Fn(&mut State, usize, &mut Tx) + Clone + 'static,
) -> El {
    let mut ctrl = SegmentedControl::new(spec.options, Some(spec.selected))
        .fit()
        .label(spec.label)
        .on_pick(on_pick);
    if spec.as_tabs {
        ctrl = ctrl.as_tabs();
    }
    if !spec.enabled {
        for i in 0..spec.options.len() {
            ctrl = ctrl.segment_state(i, rune_kit::State::Disabled);
        }
    }
    ctrl.build(kit_ref(spec.p)).key(spec.key)
}

/// Exclusive segmented choice control backed directly by [`rune_kit::SegmentedControl`].
pub fn segmented_control(
    key: impl Into<String>,
    label: impl Into<String>,
    options: &[&str],
    selected: usize,
    p: Palette,
    enabled: bool,
    on_pick: impl Fn(&mut State, usize, &mut Tx) + Clone + 'static,
) -> El {
    segmented_choice(
        SegmentedSpec {
            key: key.into(),
            label: label.into(),
            options,
            selected,
            as_tabs: false,
            p,
            enabled,
        },
        on_pick,
    )
}

/// Tab bar backed directly by [`rune_kit::SegmentedControl::as_tabs`].
pub fn segmented_tabs(
    key: impl Into<String>,
    label: impl Into<String>,
    options: &[&str],
    selected: usize,
    p: Palette,
    enabled: bool,
    on_pick: impl Fn(&mut State, usize, &mut Tx) + Clone + 'static,
) -> El {
    segmented_choice(
        SegmentedSpec {
            key: key.into(),
            label: label.into(),
            options,
            selected,
            as_tabs: true,
            p,
            enabled,
        },
        on_pick,
    )
}

/// Pre-configured [`rune_kit::TextInput`] builder for single-line fields that need extra input
/// hooks (leading icons, `on_change`, `on_submit`, `on_focus_change`, etc.).
pub fn text_input_control(
    edit: &TextEdit,
    label: impl Into<String>,
    placeholder: &str,
    p: Palette,
    enabled: bool,
    on_edit: impl Fn(&mut State) -> &mut TextEdit + 'static,
) -> TextInput {
    let mut input = TextInput::new(edit)
        .width(None)
        .text_style(type_::BODY)
        .caret_color(p.primary)
        .label(label)
        .disabled(!enabled)
        .on_edit(on_edit);
    if !placeholder.is_empty() {
        input = input.placeholder(placeholder);
    }
    if edit.is_secure() {
        input = input.secure();
    }
    input
}

/// Single-line Outlined Text Field backed directly by [`rune_kit::TextInput`].
pub fn text_field(
    edit: &TextEdit,
    key: impl Into<String>,
    label: impl Into<String>,
    placeholder: &str,
    p: Palette,
    enabled: bool,
    on_edit: impl Fn(&mut State) -> &mut TextEdit + 'static,
) -> El {
    let key = key.into();
    let focus_key = key.clone();
    text_input_control(edit, label, placeholder, p, enabled, on_edit)
        .on_focus_change(move |s: &mut State, focused, _| s.set_input_focus(&focus_key, focused))
        .build(kit_ref(p))
        .key(key)
}

/// Multi-line Outlined Text Area backed directly by [`rune_kit::TextArea`].
pub fn multiline_field(
    edit: &TextEdit,
    key: impl Into<String>,
    label: impl Into<String>,
    p: Palette,
    enabled: bool,
    on_edit: impl Fn(&mut State) -> &mut TextEdit + 'static,
) -> El {
    let key = key.into();
    let focus_key = key.clone();
    let mut area = TextArea::new(edit)
        .width(None)
        .rows(3)
        .caret_color(p.primary)
        .label(label)
        .disabled(!enabled)
        .on_edit(on_edit)
        .on_focus_change(move |s: &mut State, focused, _| s.set_input_focus(&focus_key, focused));
    if edit.is_secure() {
        area = area.secure();
    }
    area.build(kit_ref(p)).key(key)
}

/// Classify status text for semantic banner styling and screen-reader priority.
pub fn is_error_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("failed")
        || lower.contains("could not")
        || lower.contains("invalid")
        || lower.contains("error")
        || lower.contains("reader disconnected")
        || lower.contains("storage disconnected")
        || lower.contains("disconnected before")
        || lower.contains("unavailable")
        || lower.contains("outside the managed library")
        || lower.contains("must be")
        || lower.contains("must lie")
        || lower.contains("enter ")
        || lower.contains("no results")
        || lower.contains("not found")
        || lower.contains("stopped at")
        || lower.contains("choose at least")
        || lower.contains("choose an existing")
        || lower.contains("select a book")
        || lower.contains("fill in at least")
        || lower.contains("clipboard does not")
        || lower.contains("no cover image")
        || lower.contains("no embedded cover")
        || lower.contains("no matching usb")
        || lower.contains("no books targeted")
        || lower.contains("no matching books")
        || lower.contains("none of the selected")
        || lower.contains("no supported ebook")
        || lower.contains("open a library before")
        || lower.contains("has no match")
        || lower.contains("library file issue")
        || lower.contains("no bindery settings directory")
}

/// Semantic status/feedback banner for the bottom of any screen, with a live
/// [`rune_kit::Loader`] spinner when a background job is running.
pub fn status_banner(message: &str, busy: bool, p: Palette) -> El {
    let k = kit_ref(p);
    let lower = message.to_ascii_lowercase();
    let is_error = !busy && is_error_message(message);
    let is_success = !busy
        && !is_error
        && (lower.starts_with("saved")
            || lower.starts_with("added")
            || lower.starts_with("sent")
            || lower.starts_with("restored")
            || lower.starts_with("repaired")
            || lower.starts_with("updated")
            || lower.starts_with("wrote")
            || lower.starts_with("created")
            || lower.starts_with("opened")
            || lower.starts_with("copied")
            || lower.starts_with("revealed")
            || lower.starts_with("replaced")
            || lower.starts_with("exported")
            || lower.starts_with("imported")
            || lower.starts_with("recovered")
            || lower.starts_with("merged")
            || lower.starts_with("converted")
            || lower.starts_with("embedded")
            || lower.starts_with("moved")
            || lower.starts_with("renamed")
            || lower.starts_with("pasted")
            || lower.starts_with("preferred output format set")
            || lower.starts_with("no duplicate books found")
            || lower.starts_with("book restored")
            || lower.starts_with("format replaced")
            || lower.starts_with("format added")
            || lower.starts_with("loaded embedded metadata")
            || lower.starts_with("extracted cover")
            || lower.contains("saved.")
            || lower.contains("no problems found"));
    let (fill, fg, border) = if busy {
        (
            p.primary_container,
            p.on_primary_container,
            p.primary.alpha(0.35),
        )
    } else if is_error {
        (p.error_container, p.on_error_container, p.error.alpha(0.4))
    } else if is_success {
        (
            p.success_container,
            p.on_success_container,
            p.on_success_container.alpha(0.2),
        )
    } else {
        (p.surface_container_high, p.on_surface, p.outline_variant)
    };
    let mut content = row().w_full().center_y().gap(8.).shrink_by(0.);
    if busy {
        content = content.child(Loader::new().size(15.).color(fg).build(k));
    }
    content = content.child(
        text(message.to_owned())
            .font(TextStyle::new(13., 500.))
            .color(fg)
            .wrap()
            .grow(1.),
    );
    if !busy {
        content = content.child(
            row()
                .key("status-dismiss")
                .role("button")
                .label("Dismiss message")
                .focusable(true)
                .focus_highlight(fg.alpha(0.2))
                .w(22.)
                .h(22.)
                .radius(6.)
                .center()
                .hover(fg.alpha(0.14))
                .on_press(|s: &mut State| {
                    s.message.clear();
                    if let Some(ed) = s.export_editor.as_mut() {
                        ed.clear_message();
                    }
                })
                .child(rune::icon(k.glyph.close, 12.).color(fg)),
        );
    }
    col()
        .key("status")
        .role("status")
        .w_full()
        .max_h(88.)
        .px(14.)
        .py(9.)
        .radius(10.)
        .fill(fill)
        .border(1., border)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(content)
        .scroll_bar(k)
}

/// WCAG 2.1 relative contrast ratio between two Rune linear-sRGB colors.
#[cfg(test)]
pub fn contrast_ratio(a: Color, b: Color) -> f32 {
    let l1 = a.luminance().max(b.luminance());
    let l2 = a.luminance().min(b.luminance());
    (l1 + 0.05) / (l2 + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editorial_indigo_palettes_meet_wcag_aa_contrast_in_light_and_dark() {
        for dark in [false, true] {
            let p = palette(dark);
            let k = kit_ref(p);
            let mode = if dark { "dark" } else { "light" };
            assert!(contrast_ratio(k.c.text_base, k.c.page) >= 7.0);
            assert!(contrast_ratio(k.c.text_contrast, k.c.bg_contrast) >= 4.5);
            for (name, bg) in [
                ("surface", p.surface),
                ("surface_container_lowest", p.surface_container_lowest),
                ("surface_container_low", p.surface_container_low),
                ("surface_container", p.surface_container),
                ("surface_container_high", p.surface_container_high),
            ] {
                let ratio = contrast_ratio(p.on_surface, bg);
                assert!(ratio >= 7.0, "{mode}: on_surface on {name} = {ratio:.2}");
                let muted_ratio = contrast_ratio(p.on_surface_variant, bg);
                assert!(
                    muted_ratio >= 4.5,
                    "{mode}: on_surface_variant on {name} = {muted_ratio:.2}"
                );
            }
            for (name, fg, bg) in [
                ("primary", p.on_primary, p.primary),
                (
                    "primary_container",
                    p.on_primary_container,
                    p.primary_container,
                ),
                (
                    "secondary_container",
                    p.on_secondary_container,
                    p.secondary_container,
                ),
                (
                    "tertiary_container",
                    p.on_tertiary_container,
                    p.tertiary_container,
                ),
                ("error", p.on_error, p.error),
                ("error_container", p.on_error_container, p.error_container),
                (
                    "success_container",
                    p.on_success_container,
                    p.success_container,
                ),
            ] {
                let ratio = contrast_ratio(fg, bg);
                assert!(ratio >= 4.5, "{mode}: {name} contrast = {ratio:.2}");
            }
        }
    }
}
