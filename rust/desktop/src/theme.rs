//! Editorial Indigo theme built on [`rune_kit::Kit`] and `rune-kit` controls,
//! shared across every Bindery desktop screen.

use crate::State;
use rune::{
    Color, El, ScrollSpec, TextEdit, Tx, col, row, text,
    tok::{TextStyle, type_},
};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonMetrics, ButtonVariant, BySize, Callout, CalloutMetrics,
    CheckboxColors, ControlSize, DateField, DateFieldState, DateValue, Divider, FieldMetrics, Kit,
    Loader, PaletteFocus, PaletteSeed, ScrollBar, SegmentedControl, SegmentedLook,
    SegmentedMetrics, StateColors, Switch, TextArea, TextAreaMetrics, TextInput, Toolbar,
    WindowTitlebar,
};
use std::sync::OnceLock;

/// Complete tonal color scheme (Editorial Indigo seed `#3B5BA9`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Palette {
    dark: bool,
    high_contrast: bool,
    pub(crate) surface: Color,
    surface_container_lowest: Color,
    pub(crate) surface_container_low: Color,
    pub(crate) surface_container: Color,
    pub(crate) surface_container_high: Color,
    pub(crate) surface_container_highest: Color,
    pub(crate) on_surface: Color,
    pub(crate) on_surface_variant: Color,
    outline: Color,
    pub(crate) outline_variant: Color,
    pub(crate) primary: Color,
    on_primary: Color,
    pub(crate) primary_container: Color,
    pub(crate) on_primary_container: Color,
    pub(crate) secondary_container: Color,
    on_secondary_container: Color,
    tertiary_container: Color,
    pub(crate) on_tertiary_container: Color,
    error: Color,
    on_error: Color,
    error_container: Color,
    pub(crate) on_error_container: Color,
    success_container: Color,
    on_success_container: Color,
    pub(crate) shadow: Color,
}

#[cfg(test)]
fn palette(dark: bool) -> Palette {
    palette_with_contrast(dark, false)
}

pub(crate) fn palette_with_contrast(dark: bool, high_contrast: bool) -> Palette {
    if dark {
        Palette {
            dark: true,
            high_contrast,
            surface: Color::srgb(0x121318),
            surface_container_lowest: Color::srgb(0x0D0E13),
            surface_container_low: Color::srgb(0x1A1B21),
            surface_container: Color::srgb(0x1E1F26),
            surface_container_high: Color::srgb(0x282A31),
            surface_container_highest: Color::srgb(0x33353D),
            on_surface: Color::srgb(0xE3E2E9),
            on_surface_variant: Color::srgb(0xC6C5D0),
            outline: Color::srgb(0x90909A),
            outline_variant: Color::srgb(0x45464F),
            primary: Color::srgb(0xB2C5FF),
            on_primary: Color::srgb(0x002B73),
            primary_container: Color::srgb(0x21428F),
            on_primary_container: Color::srgb(0xDAE2FF),
            secondary_container: Color::srgb(0x3E4659),
            on_secondary_container: Color::srgb(0xDDE2F9),
            tertiary_container: Color::srgb(0x553F5D),
            on_tertiary_container: Color::srgb(0xF7D8FF),
            error: Color::srgb(0xFFB4AB),
            on_error: Color::srgb(0x690005),
            error_container: Color::srgb(0x93000A),
            on_error_container: Color::srgb(0xFFDAD6),
            success_container: Color::srgb(0x00522A),
            on_success_container: Color::srgb(0xC8F2D3),
            shadow: Color::BLACK.alpha(0.32),
        }
    } else {
        Palette {
            dark: false,
            high_contrast,
            surface: Color::srgb(0xFAF9FD),
            surface_container_lowest: Color::srgb(0xFFFFFF),
            surface_container_low: Color::srgb(0xF4F3FA),
            surface_container: Color::srgb(0xEEEDF4),
            surface_container_high: Color::srgb(0xE8E7EF),
            surface_container_highest: Color::srgb(0xE2E1EA),
            on_surface: Color::srgb(0x1A1B21),
            on_surface_variant: Color::srgb(0x45464F),
            outline: Color::srgb(0x767680),
            outline_variant: Color::srgb(0xC6C5D0),
            primary: Color::srgb(0x3B5BA9),
            on_primary: Color::srgb(0xFFFFFF),
            primary_container: Color::srgb(0xDAE2FF),
            on_primary_container: Color::srgb(0x001946),
            secondary_container: Color::srgb(0xDDE2F9),
            on_secondary_container: Color::srgb(0x141B2C),
            tertiary_container: Color::srgb(0xF7D8FF),
            on_tertiary_container: Color::srgb(0x27132F),
            error: Color::srgb(0xBA1A1A),
            on_error: Color::srgb(0xFFFFFF),
            error_container: Color::srgb(0xFFDAD6),
            on_error_container: Color::srgb(0x410002),
            success_container: Color::srgb(0xC8F2D3),
            on_success_container: Color::srgb(0x00210E),
            shadow: Color::BLACK.alpha(0.08),
        }
    }
}

pub(crate) const ACTION_HEIGHT: f32 = 34.;

fn build_kit(dark: bool, high_contrast: bool) -> Kit {
    let p = palette_with_contrast(dark, high_contrast);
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
    base.c.info = StateColors {
        bg: p.primary_container,
        fg: p.on_primary_container,
        border: p.primary.alpha(0.35),
        icon: p.primary,
    };
    base.c.warning = StateColors {
        bg: p.tertiary_container,
        fg: p.on_tertiary_container,
        border: p.on_tertiary_container.alpha(0.25),
        icon: p.on_tertiary_container,
    };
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

    base.radius = rune_kit::Radius {
        xs: 4.0,
        sm: 6.0,
        md: 10.0,
        lg: 12.0,
        xl: 14.0,
    };

    let mut checkbox = CheckboxColors::kit(&base);
    checkbox.fill = p.primary;
    checkbox.border = p.primary;
    checkbox.mark = p.on_primary;
    base.metrics.checkbox = Some(checkbox);
    let bm = |height, padding_x, radius, icon| ButtonMetrics {
        height,
        padding_x,
        radius,
        icon,
    };
    base.metrics.button = Some(BySize {
        mini: bm(24.0, 8.0, 6.0, 12.0),
        small: bm(28.0, 10.0, 8.0, 14.0),
        regular: bm(32.0, 12.0, 8.0, 16.0),
        large: bm(ACTION_HEIGHT, 12.0, 10.0, 16.0),
        extra_large: bm(36.0, 16.0, 18.0, 16.0),
    });
    let ibm = |size, radius, icon| rune_kit::IconButtonMetrics { size, radius, icon };
    base.metrics.icon_button = Some(BySize {
        mini: ibm(20.0, 6.0, 12.0),
        small: ibm(24.0, 8.0, 14.0),
        regular: ibm(ACTION_HEIGHT, 10.0, 16.0),
        large: ibm(36.0, 10.0, 18.0),
        extra_large: ibm(40.0, 12.0, 20.0),
    });
    base.metrics.badge = Some(rune_kit::BadgeMetrics {
        radius: 10.0,
        ..rune_kit::BadgeMetrics::kit(&base)
    });
    base.metrics.dialog = Some(rune_kit::DialogMetrics {
        radius: 16.0,
        padding: 20.0,
        border_width: 1.0,
        border_color: Some(p.outline_variant),
        close_button_size: Some(ControlSize::Small),
        ..rune_kit::DialogMetrics::kit(&base)
    });
    base.metrics.field = Some(FieldMetrics {
        height: ACTION_HEIGHT,
        large_height: ACTION_HEIGHT,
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
        height: ACTION_HEIGHT,
        padding_x: 12.0,
        radius: 10.0,
        inset: 3.0,
        gap: 2.0,
    });
    base.metrics.segmented_look = Some(SegmentedLook {
        track_border_width: 1.0,
        track_border_color: p.outline_variant,
        flat: true,
        ..SegmentedLook::kit(&base)
    });
    base.metrics.callout = Some(CalloutMetrics {
        padding_x: 16.0,
        padding_y: 12.0,
        radius: 10.0,
        ..CalloutMetrics::kit(&base)
    });
    base.metrics.disclosure_header_height = Some(32.0);
    base = base.with_fill_fields(true);

    if high_contrast {
        base.increased_contrast()
    } else {
        base
    }
}

/// Borrow the cached [`rune_kit::Kit`] aligned with Bindery's Editorial Indigo palette `p`.
pub(crate) fn kit_ref(p: Palette) -> &'static Kit {
    static LIGHT: OnceLock<Kit> = OnceLock::new();
    static DARK: OnceLock<Kit> = OnceLock::new();
    static LIGHT_HC: OnceLock<Kit> = OnceLock::new();
    static DARK_HC: OnceLock<Kit> = OnceLock::new();
    match (p.dark, p.high_contrast) {
        (false, false) => LIGHT.get_or_init(|| build_kit(false, false)),
        (true, false) => DARK.get_or_init(|| build_kit(true, false)),
        (false, true) => LIGHT_HC.get_or_init(|| build_kit(false, true)),
        (true, true) => DARK_HC.get_or_init(|| build_kit(true, true)),
    }
}

pub(crate) fn display(value: impl Into<String>, p: Palette) -> El {
    text(value.into())
        .font(TextStyle::new(28., 650.))
        .color(p.on_surface)
}

pub(crate) fn headline(value: impl Into<String>, p: Palette) -> El {
    text(value.into())
        .font(TextStyle::new(22., 620.))
        .color(p.on_surface)
}

pub(crate) fn heading(value: impl Into<String>, size: f32, p: Palette) -> El {
    text(value.into())
        .font(TextStyle::new(size, 620.))
        .color(p.on_surface)
}

pub(crate) fn title_sm(value: impl Into<String>, p: Palette) -> El {
    text(value.into())
        .font(TextStyle::new(14.5, 600.))
        .color(p.on_surface)
}

pub(crate) fn section(value: &str, p: Palette) -> El {
    text(value.to_owned())
        .font(TextStyle::new(12.5, 650.))
        .color(p.on_surface_variant)
}

pub(crate) fn field_label(value: &str, p: Palette) -> El {
    text(value.to_string())
        .font(TextStyle::new(12.5, 580.))
        .color(p.on_surface_variant)
}

pub(crate) fn muted(value: impl Into<String>, p: Palette) -> El {
    text(value.into())
        .font(type_::BODY)
        .color(p.on_surface_variant)
        .wrap()
}

/// Format a book's author list with the standard `"Unknown author"` fallback.
pub(crate) fn display_authors(authors: &[String]) -> String {
    if authors.is_empty() {
        "Unknown author".to_owned()
    } else {
        authors.join(" & ")
    }
}

/// Format a count with proper singular/plural noun.
pub(crate) fn plural(n: usize, singular: &str, plural_word: &str) -> String {
    format!("{n} {}", if n == 1 { singular } else { plural_word })
}

/// Sanitize an arbitrary string for safe use as a Rune element key segment (no `/` or spaces).
pub(crate) fn key_slug(raw: &str) -> String {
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

/// Edge-to-edge native desktop top bar backed by [`rune_kit::Toolbar`] with a hairline divider.
pub(crate) fn top_bar_toolbar(toolbar: Toolbar, insets: rune::ChromeInsets, p: Palette) -> El {
    let k = kit_ref(p);
    let left = if insets.leading > 0.0 {
        insets.leading
    } else {
        8.0
    };
    let right = if insets.trailing > 0.0 {
        insets.trailing
    } else {
        8.0
    };
    let height = 56.0_f32.max(insets.height);
    col()
        .w_full()
        .fill(p.surface_container_low)
        .pt(insets.top)
        .child(
            row()
                .w_full()
                .h(height)
                .center_y()
                .window_drag()
                .pl(left)
                .pr(right)
                .child(toolbar.label("Page actions").build(k).w_full()),
        )
        .child(Divider::horizontal().build(k))
}

/// Edge-to-edge native desktop top bar backed by [`rune_kit::WindowTitlebar`] with a hairline
/// bottom divider.
pub(crate) fn top_bar(content: El, insets: rune::ChromeInsets, p: Palette) -> El {
    let k = kit_ref(p);
    let leading_pad = if insets.leading > 0.0 { 12.0 } else { 20.0 };
    let trailing_pad = if insets.trailing > 0.0 { 12.0 } else { 20.0 };
    let height = 56.0_f32.max(insets.height) + insets.top;
    col()
        .w_full()
        .child(
            WindowTitlebar::from_insets(insets)
                .key("toolbar")
                .height(height)
                .top_padding(insets.top)
                .leading_padding(leading_pad)
                .trailing_padding(trailing_pad)
                .gap(0.0)
                .fill(p.surface_container_low)
                .tabs(content)
                .build(k)
                .label("Page actions"),
        )
        .child(Divider::horizontal().build(k))
}

/// Scroll the form and results together so a tall form cannot hide the results.
pub(crate) fn scroll_page(key: &'static str, content: El, max_width: f32, p: Palette) -> El {
    col()
        .key(key)
        .w_full()
        .min_h(0.)
        .grow(1.)
        .padding(20.)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            row()
                .w_full()
                .shrink_by(0.)
                .child(rune::el().grow(1.))
                .child(content.w_full().min_w(0.).max_w(max_width))
                .child(rune::el().grow(1.)),
        )
        .scroll_bar(kit_ref(p))
}

/// Clean elevated content surface (e.g., data table or primary pane).
pub(crate) fn surface_card(p: Palette) -> El {
    col()
        .w_full()
        .radius(14.)
        .fill(p.surface_container_lowest)
        .border(1., p.outline_variant)
}

/// Semantic badge tones backed directly by [`rune_kit::Badge`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BadgeTone {
    Neutral,
    Subtle,
    Accent,
    Primary,
    Success,
    Error,
    Tertiary,
}

/// Status pill backed directly by [`rune_kit::Badge`].
pub(crate) fn badge(label: impl Into<String>, tone: BadgeTone, p: Palette) -> El {
    let badge = Badge::new(label).standard();
    let styled = match tone {
        BadgeTone::Neutral => badge.colors(p.secondary_container, p.on_secondary_container, None),
        BadgeTone::Subtle => badge.variant(BadgeVariant::Subtle),
        BadgeTone::Accent => badge.variant(BadgeVariant::Accent),
        BadgeTone::Primary => badge.colors(p.primary_container, p.on_primary_container, None),
        BadgeTone::Success => badge.variant(BadgeVariant::Success),
        BadgeTone::Error => badge.variant(BadgeVariant::Danger),
        BadgeTone::Tertiary => badge.variant(BadgeVariant::Warning),
    };
    styled.build(kit_ref(p))
}

pub(crate) fn metadata_list(rows: Vec<(String, String)>, p: Palette) -> El {
    let mut list = rune_kit::DescriptionList::new()
        .control_size(ControlSize::Small)
        .label_width(92.)
        .column_gap(8.)
        .row_gap(8.);
    for (label, value) in rows {
        list = list.item_el(
            format!("{label}:"),
            text(value)
                .font(TextStyle::new(12., 440.).lh(16.))
                .color(p.on_surface)
                .wrap()
                .wrap_anywhere()
                .w_full()
                .selectable(true),
        );
    }
    list.build(kit_ref(p))
}

pub(crate) fn confirmation(message: String, cancel: El, confirm: El, p: Palette) -> El {
    Callout::danger()
        .description(message)
        .description_color(p.on_error_container)
        .wrap_anywhere()
        .action(cancel)
        .action(confirm)
        .build(kit_ref(p))
        .min_w(0.)
}

pub(crate) fn reader_warning(message: &str, p: Palette) -> El {
    Callout::warning()
        .description(message)
        .description_color(p.on_tertiary_container)
        .wrap_anywhere()
        .build(kit_ref(p))
}

pub(crate) fn card(p: Palette) -> El {
    col()
        .w_full()
        .padding(16.)
        .gap(12.)
        .radius(14.)
        .fill(p.surface_container_low)
        .border(1., p.outline_variant)
}

/// Full-width page/tool card with generous 20pt padding and standard 12pt section rhythm.
pub(crate) fn page_card(p: Palette) -> El {
    card(p).padding(20.)
}

pub(crate) fn elevated_card(p: Palette) -> El {
    let k = kit_ref(p);
    k.elevate(
        col()
            .padding(20.)
            .gap(12.)
            .radius(16.)
            .fill(p.surface_container)
            .border(1., p.outline_variant),
        &k.elevation.raised,
    )
}

/// Borderless tonal inset panel for nested sub-blocks inside a card or sidebar.
pub(crate) fn inset_panel(p: Palette) -> El {
    col()
        .w_full()
        .padding(12.)
        .gap(8.)
        .radius(10.)
        .fill(p.surface_container)
}

/// Keep library-supplied labels readable on hover and available to assistive technology.
pub(crate) fn value_button(label: impl Into<String>) -> Button {
    let label = label.into();
    action_button(&label)
        .control_size(ControlSize::Small)
        .help(label)
}

fn action_button(label: &str) -> Button {
    let label = label.to_owned();
    Button::new(&label)
        .control_size(ControlSize::Large)
        .label_with(move |font, ink| {
            text(label)
                .key("label")
                .font(font)
                .color(ink)
                .min_w(0.)
                .shrink()
                .truncate()
        })
}

/// Primary Filled Button backed by [`rune_kit::Button`] (`ButtonVariant::Contrast`).
pub(crate) fn filled_button(
    key: &str,
    label: &str,
    p: Palette,
    enabled: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    action_button(label)
        .variant(ButtonVariant::Contrast)
        .disabled(!enabled)
        .on_press(action)
        .build(kit_ref(p))
        .max_w_full()
        .key(key.to_owned())
}

/// Apply Bindery's tonal neutral button variant and secondary-container ink/icon colors.
pub(crate) fn tonal_skin(btn: Button, p: Palette) -> Button {
    btn.variant(ButtonVariant::Neutral).skin_with(move |skin| {
        skin.ink(p.on_secondary_container)
            .icon(p.on_secondary_container)
    })
}

/// Build deduplicated [`rune_kit::SelectOption`] items for an enumeration column,
/// skipping empty values, avoiding sentinel collisions with `empty_label`, and
/// appending an out-of-enum legacy `current` value if non-empty.
pub(crate) fn enum_select_options(
    values: &[String],
    current: &str,
    empty_label: &str,
) -> Vec<rune_kit::SelectOption> {
    let sentinel_label = if values.iter().any(|v| v == empty_label) {
        format!("({empty_label})")
    } else {
        empty_label.to_owned()
    };
    let mut options = Vec::with_capacity(values.len() + 2);
    options.push(rune_kit::SelectOption::new("", sentinel_label));
    let mut seen = std::collections::BTreeSet::new();
    for v in values {
        if !v.is_empty() && seen.insert(v.as_str()) {
            options.push(rune_kit::SelectOption::new(v.as_str(), v.as_str()));
        }
    }
    if !current.is_empty() && seen.insert(current) {
        options.push(rune_kit::SelectOption::new(current, current));
    }
    options
}

/// Medium-emphasis Tonal Button backed by [`rune_kit::Button`] (`ButtonVariant::Neutral`).
pub(crate) fn tonal_button(
    key: &str,
    label: &str,
    p: Palette,
    enabled: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    tonal_skin(action_button(label), p)
        .disabled(!enabled)
        .on_press(action)
        .build(kit_ref(p))
        .max_w_full()
        .key(key.to_owned())
}

/// Standard Outlined Button backed by [`rune_kit::Button`] (`ButtonVariant::Outline`).
pub(crate) fn button(
    key: &str,
    label: &str,
    p: Palette,
    enabled: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    action_button(label)
        .variant(ButtonVariant::Outline)
        .disabled(!enabled)
        .on_press(action)
        .build(kit_ref(p))
        .max_w_full()
        .key(key.to_owned())
}

fn danger_button_sized(
    key: &str,
    label: &str,
    size: ControlSize,
    p: Palette,
    enabled: bool,
    solid: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let base = action_button(label).control_size(size);
    let styled = if solid {
        base.variant(ButtonVariant::Contrast)
            .skin_with(move |skin| skin.fill(p.error).ink(p.on_error).icon(p.on_error))
    } else {
        base.variant(ButtonVariant::Danger).skin_with(move |skin| {
            skin.fill(p.error_container)
                .ink(p.on_error_container)
                .icon(p.on_error_container)
        })
    };
    styled
        .disabled(!enabled)
        .on_press(action)
        .build(kit_ref(p))
        .max_w_full()
        .key(key.to_owned())
}

/// Destructive / Error Button backed directly by [`rune_kit::Button`].
/// `solid = true` uses solid `error` for final irreversible confirmation;
/// `solid = false` uses tonal `error_container` for initial destructive actions.
pub(crate) fn danger_button(
    key: &str,
    label: &str,
    p: Palette,
    enabled: bool,
    solid: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    danger_button_sized(key, label, ControlSize::Large, p, enabled, solid, action)
}

/// Compact tonal danger button for dense list rows (e.g., file browsers).
pub(crate) fn danger_button_small(
    key: &str,
    label: &str,
    p: Palette,
    enabled: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    danger_button_sized(key, label, ControlSize::Small, p, enabled, false, action)
}

/// Accessible toggle switch backed by [`rune_kit::Switch`].
pub(crate) fn switch_control(
    key: impl Into<String>,
    label: impl Into<String>,
    checked: bool,
    p: Palette,
    enabled: bool,
    on_toggle: impl Fn(&mut State) + 'static,
) -> El {
    Switch::new(checked)
        .standard()
        .label(label)
        .disabled(!enabled)
        .on_toggle(on_toggle)
        .build(kit_ref(p))
        .key(key.into())
}

/// Spec for [`field_select`].
pub(crate) struct FieldSelectSpec<'a> {
    pub(crate) key: String,
    pub(crate) label: String,
    pub(crate) current: Option<&'a str>,
    pub(crate) width: Option<f32>,
    pub(crate) disabled: bool,
    pub(crate) p: Palette,
}

/// Standard field-appearance [`rune_kit::Select`] at `ControlSize::Large`.
pub(crate) fn field_select(
    spec: FieldSelectSpec<'_>,
    options: impl IntoIterator<Item = rune_kit::SelectOption>,
    state: rune_kit::SelectState,
    state_mut: impl Fn(&mut State) -> &mut rune_kit::SelectState + 'static,
    on_choose: impl Fn(&mut State, &str, &mut Tx) + Clone + 'static,
    overlays: &mut Vec<El>,
) -> El {
    let mut sel = rune_kit::Select::options(spec.key, options)
        .label(spec.label)
        .current(spec.current)
        .appearance(rune_kit::SelectAppearance::Field)
        .control_size(ControlSize::Large)
        .open_state(&state, state_mut)
        .disabled(spec.disabled)
        .on_choose(on_choose);
    sel = match spec.width {
        Some(w) => sel.width(w),
        None => sel.fill(),
    };
    sel.build(kit_ref(spec.p), overlays)
}

/// Spec for [`field_combobox`].
pub(crate) struct FieldComboboxSpec<'a> {
    pub(crate) key: &'a str,
    pub(crate) label: &'a str,
    pub(crate) current_id: Option<&'a str>,
    pub(crate) current_label: Option<&'a str>,
    pub(crate) placeholder: &'a str,
    pub(crate) search_placeholder: String,
    pub(crate) width: Option<f32>,
    pub(crate) disabled: bool,
    pub(crate) p: Palette,
}

/// Full-height (`ACTION_HEIGHT`) field-trigger [`rune_kit::Combobox`].
pub(crate) fn field_combobox(
    spec: FieldComboboxSpec<'_>,
    options: &[rune_kit::ComboboxOption],
    state: &rune_kit::ComboboxState,
    state_mut: impl Fn(&mut State) -> &mut rune_kit::ComboboxState + 'static,
    on_choose: impl Fn(&mut State, &str, &mut Tx) + 'static,
    overlays: &mut Vec<El>,
) -> El {
    let fill = spec.width.is_none();
    let mut trigger = rune_kit::Select::new::<&str>(format!("{}-value", spec.key), &[])
        .current(spec.current_label)
        .placeholder(spec.placeholder)
        .label(spec.label)
        .appearance(rune_kit::SelectAppearance::Field)
        .control_size(ControlSize::Large)
        .disabled(spec.disabled);
    if let Some(w) = spec.width {
        trigger = trigger.width(w);
    }
    if fill {
        trigger = trigger.fill();
    }
    let mut combo = rune_kit::Combobox::new(spec.key, state, options, state_mut)
        .label(spec.label)
        .placeholder(spec.placeholder)
        .search_placeholder(spec.search_placeholder)
        .trigger(trigger.trigger(kit_ref(spec.p)))
        .disabled(spec.disabled)
        .on_choose(on_choose);
    if let Some(cur) = spec.current_id {
        combo = combo.current(Some(cur));
    }
    combo = match spec.width {
        Some(w) => combo.width(w),
        None => combo.fill(),
    };
    combo.build(kit_ref(spec.p), overlays)
}

/// Spec for [`pick_value_combobox`] ("Pick…" button trigger paired with searchable value list).
pub(crate) struct PickComboboxSpec<'a> {
    pub(crate) combo_key: String,
    pub(crate) trigger_key: String,
    pub(crate) label: String,
    pub(crate) search_placeholder: String,
    pub(crate) current: Option<&'a str>,
    pub(crate) disabled: bool,
    pub(crate) p: Palette,
}

/// Compact "Pick…" button backed by a searchable [`rune_kit::Combobox`].
pub(crate) fn pick_value_combobox(
    spec: PickComboboxSpec<'_>,
    values: &[String],
    state: &rune_kit::ComboboxState,
    state_mut: impl Fn(&mut State) -> &mut rune_kit::ComboboxState + 'static,
    on_choose: impl Fn(&mut State, &str, &mut Tx) + 'static,
    overlays: &mut Vec<El>,
) -> Option<El> {
    if values.is_empty() {
        return None;
    }
    let kit = kit_ref(spec.p);
    let options: Vec<rune_kit::ComboboxOption> = values
        .iter()
        .map(|v| rune_kit::ComboboxOption::new(v.clone(), v.clone()))
        .collect();
    let trigger = Button::new("Pick…")
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Large)
        .disabled(spec.disabled)
        .build(kit)
        .key(spec.trigger_key);
    let mut combo = rune_kit::Combobox::new(spec.combo_key, state, &options, state_mut)
        .label(spec.label)
        .search_placeholder(spec.search_placeholder)
        .width(240.)
        .trigger(trigger)
        .disabled(spec.disabled)
        .on_choose(on_choose);
    if let Some(cur) = spec.current {
        combo = combo.current(Some(cur));
    }
    Some(combo.build(kit, overlays))
}

/// Suggestion chip tray shown under a focused metadata or bulk field.
pub(crate) fn suggestion_chips_panel(
    panel_key: String,
    chip_key_prefix: &str,
    heading_note: Option<&str>,
    suggestions: Vec<String>,
    p: Palette,
    ready: bool,
    on_pick: impl Fn(&mut State, &str) + Clone + 'static,
) -> Option<El> {
    if suggestions.is_empty() {
        return None;
    }
    let kit = kit_ref(p);
    let mut chips = row().w_full().gap(8.).flex_wrap();
    for (idx, val) in suggestions.into_iter().enumerate() {
        let picked = val.clone();
        let cb = on_pick.clone();
        chips = chips.child(
            value_button(&val)
                .variant(ButtonVariant::Outline)
                .disabled(!ready)
                .on_press(move |s: &mut State| cb(s, &picked))
                .build(kit)
                .max_w_full()
                .key(format!("{chip_key_prefix}-{idx}")),
        );
    }
    let mut panel = inset_panel(p).key(panel_key).padding(8.);
    if let Some(note) = heading_note {
        panel = panel.child(muted(note, p));
    }
    Some(panel.child(chips))
}

const EDITOR_RATING_LABELS: &[&str] = &["Off", "1 ★", "2 ★", "3 ★", "4 ★", "5 ★"];
const BULK_RATING_LABELS: &[&str] = &["Keep", "Clear", "1 ★", "2 ★", "3 ★", "4 ★", "5 ★"];

/// Shared 5-star rating segmented control for Metadata Editor (`allow_keep = false`) and
/// Bulk Editor (`allow_keep = true`).
pub(crate) fn rating_segmented(
    key: impl Into<String>,
    label: impl Into<String>,
    allow_keep: bool,
    selected: usize,
    p: Palette,
    enabled: bool,
    on_pick: impl Fn(&mut State, usize, &mut Tx) + Clone + 'static,
) -> El {
    let labels = if allow_keep {
        BULK_RATING_LABELS
    } else {
        EDITOR_RATING_LABELS
    };
    segmented_control(key, label, labels, selected, p, enabled, on_pick)
}

/// Parse a Calibre/ISO date (`YYYY-MM-DD…`, `YYYY-MM`, or `YYYY`) into a [`rune_kit::DateValue`].
pub(crate) fn parse_date_value(raw: &str) -> Option<DateValue> {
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
fn local_today_date() -> Option<DateValue> {
    parse_date_value(&bindery_catalogue::local_today())
}

/// Pre-configured [`rune_kit::DateField`] builder with local today highlight.
pub(crate) fn date_field(
    state: &DateFieldState,
    key: impl Into<String>,
    label: impl Into<String>,
    enabled: bool,
    on_edit: impl Fn(&mut State) -> &mut DateFieldState + 'static,
) -> DateField {
    let mut field = DateField::new(state)
        .key(key)
        .label(label)
        .width(None)
        .disabled(!enabled)
        .on_edit(on_edit);
    if let Some(today) = local_today_date() {
        field = field.today(today);
    }
    field
}

struct SegmentedSpec<'a> {
    key: String,
    label: String,
    options: &'a [&'a str],
    selected: Option<usize>,
    as_tabs: bool,
    scrolls: bool,
    p: Palette,
    enabled: bool,
}

fn segmented_choice(
    spec: SegmentedSpec<'_>,
    on_pick: impl Fn(&mut State, usize, &mut Tx) + Clone + 'static,
) -> El {
    let mut ctrl = SegmentedControl::new(spec.options, spec.selected)
        .fit()
        .label(spec.label)
        .on_pick(on_pick);
    if spec.as_tabs {
        ctrl = ctrl.as_tabs();
    }
    if spec.scrolls {
        ctrl = ctrl.scrolls(true);
    }
    if !spec.enabled {
        for i in 0..spec.options.len() {
            ctrl = ctrl.segment_state(i, rune_kit::State::Disabled);
        }
    }
    ctrl.build(kit_ref(spec.p)).max_w_full().key(spec.key)
}

/// Exclusive segmented choice control backed directly by [`rune_kit::SegmentedControl`].
pub(crate) fn segmented_control(
    key: impl Into<String>,
    label: impl Into<String>,
    options: &[&str],
    selected: usize,
    p: Palette,
    enabled: bool,
    on_pick: impl Fn(&mut State, usize, &mut Tx) + Clone + 'static,
) -> El {
    segmented_control_opt(key, label, options, Some(selected), p, enabled, on_pick)
}

/// Exclusive segmented choice control where none of the presets may currently be active.
pub(crate) fn segmented_control_opt(
    key: impl Into<String>,
    label: impl Into<String>,
    options: &[&str],
    selected: Option<usize>,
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
            scrolls: false,
            p,
            enabled,
        },
        on_pick,
    )
}

/// Exclusive segmented choice control that scrolls horizontally when options exceed the container.
pub(crate) fn segmented_control_scroll(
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
            selected: Some(selected),
            as_tabs: false,
            scrolls: true,
            p,
            enabled,
        },
        on_pick,
    )
}

/// Tab bar backed directly by [`rune_kit::SegmentedControl::as_tabs`].
pub(crate) fn segmented_tabs(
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
            selected: Some(selected),
            as_tabs: true,
            scrolls: true,
            p,
            enabled,
        },
        on_pick,
    )
}

/// Pre-configured [`rune_kit::TextInput`] builder for single-line fields that need extra input
/// hooks (leading icons, `on_change`, `on_submit`, `on_focus_change`, etc.).
pub(crate) fn text_input_control(
    edit: &TextEdit,
    label: impl Into<String>,
    placeholder: &str,
    p: Palette,
    enabled: bool,
    on_edit: impl Fn(&mut State) -> &mut TextEdit + 'static,
) -> TextInput {
    let mut input = TextInput::new(edit)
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

/// Search/filter input backed by [`rune_kit::TextInput`] with `InputMode::Search`, search glyph,
/// and a clear button whenever non-empty and enabled.
pub(crate) fn search_input_control(
    edit: &TextEdit,
    label: impl Into<String>,
    placeholder: &str,
    p: Palette,
    enabled: bool,
    on_edit: impl Fn(&mut State) -> &mut TextEdit + 'static,
    on_clear: impl Fn(&mut State, &mut Tx) + 'static,
) -> TextInput {
    let mut input = text_input_control(edit, label, placeholder, p, enabled, on_edit)
        .input_mode(rune::InputMode::Search)
        .leading_icon(kit_ref(p).glyph.search);
    if !edit.text.is_empty() && enabled {
        input = input.clear_button().on_action(on_clear);
    }
    input
}

/// Single-line Outlined Text Field backed directly by [`rune_kit::TextInput`].
pub(crate) fn text_field(
    edit: &TextEdit,
    key: impl Into<String>,
    label: impl Into<String>,
    placeholder: &str,
    p: Palette,
    enabled: bool,
    on_edit: impl Fn(&mut State) -> &mut TextEdit + 'static,
) -> El {
    text_input_control(edit, label, placeholder, p, enabled, on_edit)
        .build(kit_ref(p))
        .key(key.into())
}

/// Multi-line Outlined Text Area with OS spellcheck, Return-as-newline, and internal scroll bar
/// for prose fields (descriptions, notes).
pub(crate) fn prose_field(
    edit: &TextEdit,
    key: impl Into<String>,
    label: impl Into<String>,
    p: Palette,
    enabled: bool,
    on_edit: impl Fn(&mut State) -> &mut TextEdit + 'static,
) -> El {
    let area = TextArea::new(edit)
        .auto_grow(3, 8)
        .scroll_bar(true)
        .return_inserts_newline(true)
        .caret_color(p.primary)
        .label(label)
        .spellcheck(true)
        .disabled(!enabled)
        .on_edit(on_edit);
    area.build(kit_ref(p)).key(key.into())
}

/// Semantic severity for the bottom status banner and screen-reader announcements.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum StatusLevel {
    #[default]
    Info,
    Success,
    Error,
}

/// Semantic status/feedback banner for the bottom of any screen, with a live
/// [`rune_kit::Loader`] spinner when a background job is running.
pub(crate) fn status_banner(message: &str, level: StatusLevel, busy: bool, p: Palette) -> El {
    let k = kit_ref(p);
    let (mut banner, fg) = if busy {
        (Callout::info(), p.on_primary_container)
    } else {
        match level {
            StatusLevel::Error => (Callout::danger(), p.on_error_container),
            StatusLevel::Success => (Callout::success(), p.on_success_container),
            StatusLevel::Info => (Callout::neutral(), p.on_surface),
        }
    };
    if busy {
        banner = banner.leading(Loader::new().size(16.).color(fg).build(k));
    } else {
        banner = banner
            .hide_icon()
            .on_close(|s: &mut State| s.clear_message());
    }
    let role = if !busy && level == StatusLevel::Error {
        "alert"
    } else {
        "status"
    };
    banner
        .role(role)
        .child(
            col()
                .key("status-message")
                .w_full()
                .max_h(68.)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(
                    text(message)
                        .font(TextStyle::new(13., 500.))
                        .color(fg)
                        .wrap()
                        .w_full()
                        .wrap_anywhere()
                        .shrink_by(0.),
                )
                .scroll_bar(k),
        )
        .build(k)
        .key("status")
        .center_y()
        .max_h(88.)
}

pub(crate) fn half_star_rating_columns(
    root: &std::path::Path,
    cols: &[bindery_catalogue::library::CustomColumnSummary],
) -> std::collections::BTreeSet<String> {
    if cols.iter().any(|c| c.editable && c.kind == "rating") {
        bindery_catalogue::custom::device_fields(root, None)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(k, v)| {
                (v["display"]["allow_half_stars"].as_bool() == Some(true)).then_some(k)
            })
            .collect()
    } else {
        std::collections::BTreeSet::new()
    }
}

pub(crate) fn is_odd_half_star(raw: &str) -> bool {
    raw.parse::<i64>()
        .is_ok_and(|n| (1..=10).contains(&n) && n % 2 != 0)
}

pub(crate) fn half_star_rating_options(allow_keep: bool) -> Vec<rune_kit::SelectOption> {
    let mut options = Vec::with_capacity(if allow_keep { 12 } else { 11 });
    if allow_keep {
        options.push(rune_kit::SelectOption::new("", "Keep"));
        options.push(rune_kit::SelectOption::new("0", "Clear"));
    } else {
        options.push(rune_kit::SelectOption::new("", "Off"));
    }
    options.extend([
        rune_kit::SelectOption::new("1", "0.5 ★"),
        rune_kit::SelectOption::new("2", "1 ★"),
        rune_kit::SelectOption::new("3", "1.5 ★"),
        rune_kit::SelectOption::new("4", "2 ★"),
        rune_kit::SelectOption::new("5", "2.5 ★"),
        rune_kit::SelectOption::new("6", "3 ★"),
        rune_kit::SelectOption::new("7", "3.5 ★"),
        rune_kit::SelectOption::new("8", "4 ★"),
        rune_kit::SelectOption::new("9", "4.5 ★"),
        rune_kit::SelectOption::new("10", "5 ★"),
    ]);
    options
}

/// WCAG 2.1 relative contrast ratio between two Rune linear-sRGB colors.
#[cfg(test)]
fn contrast_ratio(a: Color, b: Color) -> f32 {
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
            for (name, state, expected_bg, expected_fg) in [
                (
                    "info",
                    k.c.info,
                    p.primary_container,
                    p.on_primary_container,
                ),
                (
                    "warning",
                    k.c.warning,
                    p.tertiary_container,
                    p.on_tertiary_container,
                ),
                (
                    "danger",
                    k.c.danger,
                    p.error_container,
                    p.on_error_container,
                ),
                (
                    "success",
                    k.c.success,
                    p.success_container,
                    p.on_success_container,
                ),
            ] {
                assert_eq!(state.bg, expected_bg, "{mode}: kit {name} bg mismatch");
                assert_eq!(state.fg, expected_fg, "{mode}: kit {name} fg mismatch");
                let ratio = contrast_ratio(state.fg, state.bg);
                assert!(ratio >= 4.5, "{mode}: kit {name} contrast = {ratio:.2}");
            }
        }
    }
}
