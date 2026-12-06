//! Editorial Indigo theme built on [`rune_kit::Kit`] and `rune-kit` controls,
//! shared across every Bindery desktop screen.

use crate::State;
use rune::{
    Color, El, ScrollSpec, TextEdit, Tx, col, row, text, text_input,
    tok::{TextStyle, type_},
};
use rune_kit::{
    Button, ButtonMetrics, ButtonSkin, ButtonVariant, BySize, Checkbox, CheckboxColors,
    ControlSize, Divider, Keybind, Kit, Loader, PaletteFocus, PaletteSeed, ScrollBar, StateColors,
    Switch,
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

/// Derive a [`rune_kit::Kit`] aligned with Bindery's Editorial Indigo palette `p`.
pub fn kit_for(p: Palette) -> Kit {
    let mut k = Kit::from_palette_focus(
        PaletteSeed {
            bg: p.surface,
            fg: p.on_surface,
            accent: p.primary,
        },
        PaletteFocus::Accent,
    );
    k.c.page = p.surface;
    k.c.bg_base = p.surface_container_lowest;
    k.c.bg_deep = p.surface;
    k.c.layer_01 = p.surface_container_low;
    k.c.layer_02 = p.surface_container;
    k.c.layer_03 = p.surface_container_high;
    k.c.layer_04 = p.surface_container_highest;
    k.c.bg_contrast = p.primary;
    k.c.text_contrast = p.on_primary;
    k.c.icon_contrast = p.on_primary;
    k.c.bg_accent = p.primary;
    k.c.bg_button_neutral = p.secondary_container;
    k.c.text_base = p.on_surface;
    k.c.text_muted = p.on_surface_variant;
    k.c.text_accent = p.primary;
    k.c.icon_base = p.on_surface;
    k.c.icon_muted = p.on_surface_variant;
    k.c.icon_accent = p.primary;
    k.c.border_base = p.outline_variant;
    k.c.border_muted = p.outline_variant;
    k.c.border_strong = p.outline;
    k.c.border_focus = p.primary;
    k.c.surface_base = p.surface_container_lowest;
    k.c.surface_raised = p.surface_container_low;
    k.c.surface_raised_base = p.surface_container_low;
    k.c.surface_hover = p.surface_container_high;
    k.c.border_weak = p.outline_variant;
    k.c.border_hover = p.outline;
    k.c.std_text = p.on_surface;
    k.c.std_icon = p.on_surface;
    k.c.danger = StateColors {
        bg: p.error_container,
        fg: p.on_error_container,
        border: p.error.alpha(0.35),
        icon: p.error,
    };
    k.c.success = StateColors {
        bg: p.success_container,
        fg: p.on_success_container,
        border: p.on_success_container.alpha(0.25),
        icon: p.on_success_container,
    };
    k.c.scrim = Color::BLACK.alpha(if p.dark { 0.62 } else { 0.48 });

    k.metrics.checkbox = Some(CheckboxColors {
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
    k.metrics.button = Some(BySize {
        mini: bm(24.0, 8.0, 6.0, 12.0),
        small: bm(28.0, 10.0, 8.0, 14.0),
        regular: bm(32.0, 11.0, 8.0, 16.0),
        large: bm(34.0, 12.0, 10.0, 16.0),
        extra_large: bm(36.0, 16.0, 18.0, 16.0),
    });
    k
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

pub fn divider(p: Palette) -> El {
    let k = kit_for(p);
    Divider::horizontal().build(&k)
}

pub fn subtle_divider(p: Palette) -> El {
    let k = kit_for(p);
    Divider::horizontal().build(&k).opacity(0.5)
}

pub fn v_divider(p: Palette) -> El {
    let k = kit_for(p);
    Divider::vertical().build(&k).h(20.)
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
        .child(divider(p))
}

/// Clean elevated content surface (e.g., data table or primary pane).
pub fn surface_card(p: Palette) -> El {
    col()
        .w_full()
        .radius(14.)
        .fill(p.surface_container_lowest)
        .border(1., p.outline_variant)
}

pub fn badge(label: impl Into<String>, fill: Color, fg: Color) -> El {
    let label = label.into();
    row()
        .role("status")
        .label(label.clone())
        .px(8.)
        .py(2.)
        .radius(6.)
        .fill(fill)
        .center()
        .child(
            text(label)
                .font(TextStyle::new(11.5, 620.))
                .color(fg)
                .a11y_hidden(),
        )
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
    let k = kit_for(p);
    Button::new(label)
        .variant(ButtonVariant::Contrast)
        .control_size(ControlSize::ExtraLarge)
        .disabled(!enabled)
        .on_press_tx(action)
        .build(&k)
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
    let mut k = kit_for(p);
    k.c.text_base = p.on_secondary_container;
    Button::new(label)
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Large)
        .disabled(!enabled)
        .on_press_tx(action)
        .build(&k)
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
    let k = kit_for(p);
    Button::new(label)
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Large)
        .disabled(!enabled)
        .on_press_tx(action)
        .build(&k)
        .key(key.to_owned())
}

/// Destructive / Error Button painted via [`rune_kit::ButtonSkin`].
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
    let k = kit_for(p);
    let skin = if solid {
        ButtonSkin {
            fill: p.error,
            sheen: None,
            shadows: k.elevation.button_contrast.clone(),
            ring: None,
            hover: k.on(k.c.contrast_hover, p.error),
            pressed: k.on(k.c.contrast_pressed, p.error),
            ink: p.on_error,
            icon: p.on_error,
            disabled_opacity: 0.42,
        }
    } else {
        ButtonSkin {
            fill: p.error_container,
            sheen: None,
            shadows: Vec::new(),
            ring: Some((1.0, p.error.alpha(0.35))),
            hover: k.c.hover,
            pressed: k.c.pressed,
            ink: p.on_error_container,
            icon: p.on_error_container,
            disabled_opacity: 0.42,
        }
    };
    let state = if enabled {
        rune_kit::State::Rest
    } else {
        rune_kit::State::Disabled
    };
    let base = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .h(34.)
        .px(if solid { 14. } else { 12. })
        .center()
        .radius(if solid { 18. } else { 10. })
        .child(
            text(label.to_owned())
                .font(k.ty.ui_medium)
                .color(skin.ink)
                .a11y_hidden(),
        );
    let painted = k.disabled_dim_alpha(
        skin.paint(&k, base, state, true),
        !enabled,
        skin.disabled_opacity,
    );
    if enabled {
        painted.on_press_tx(action)
    } else {
        painted.disabled(true)
    }
}

/// Navigation Pill for top bar and section tabs backed by [`rune_kit::Button`].
pub fn nav_button(
    key: &str,
    label: &str,
    active: bool,
    p: Palette,
    enabled: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let mut k = kit_for(p);
    if active {
        k.c.bg_button_neutral = p.primary_container;
        k.c.text_base = p.on_primary_container;
    }
    let variant = if active {
        ButtonVariant::Neutral
    } else {
        ButtonVariant::GhostMuted
    };
    Button::new(label)
        .variant(variant)
        .control_size(ControlSize::Large)
        .pressed(active)
        .disabled(!enabled)
        .on_press_tx(action)
        .build(&k)
        .key(key.to_owned())
}

/// Navigation Drawer / Settings Sidebar item (full-width, left-aligned).
pub fn sidebar_item(
    key: &str,
    label: &str,
    active: bool,
    p: Palette,
    enabled: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let k = kit_for(p);
    let (fill, fg, hover, press, weight) = if active {
        (
            p.primary_container,
            p.on_primary_container,
            p.primary_container,
            p.primary_container,
            620.,
        )
    } else {
        (
            Color::TRANSPARENT,
            p.on_surface,
            p.surface_container_high,
            p.surface_container_highest,
            500.,
        )
    };
    let item = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .focusable(enabled)
        .focus_highlight(p.primary)
        .w_full()
        .h(36.)
        .px(12.)
        .center_y()
        .radius(10.)
        .fill(fill)
        .token_motion(k.motion.control)
        .child(
            text(label.to_owned())
                .font(TextStyle::new(13.5, weight))
                .color(fg)
                .truncate(),
        );
    if enabled {
        item.hover(hover).press_fill(press).on_press_tx(action)
    } else {
        item.disabled(true).opacity(0.42)
    }
}

/// Choice / Filter / Toggle Chip backed by [`rune_kit::Button`].
pub fn chip_button(
    key: &str,
    label: &str,
    selected: bool,
    p: Palette,
    enabled: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let mut k = kit_for(p);
    let variant = if selected {
        k.c.bg_button_neutral = p.primary_container;
        k.c.text_base = p.on_primary_container;
        ButtonVariant::Neutral
    } else {
        ButtonVariant::Outline
    };
    Button::new(label)
        .variant(variant)
        .control_size(ControlSize::Regular)
        .pressed(selected)
        .disabled(!enabled)
        .on_press_tx(action)
        .build(&k)
        .key(key.to_owned())
}

/// Accessible icon-only checkbox backed by [`rune_kit::Checkbox`].
pub fn checkbox(
    key: impl Into<String>,
    label: impl Into<String>,
    checked: bool,
    p: Palette,
    enabled: bool,
    on_toggle: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let k = kit_for(p);
    Checkbox::new(checked)
        .label(label)
        .hide_label()
        .disabled(!enabled)
        .on_toggle_tx(on_toggle)
        .build(&k)
        .key(key.into())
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
    let k = kit_for(p);
    Switch::new(checked)
        .label(label)
        .disabled(!enabled)
        .on_toggle(on_toggle)
        .build(&k)
        .key(key.into())
}

/// Native keycap badge row backed by [`rune_kit::Keybind`].
pub fn keybind<S: AsRef<str>>(keys: &[S], p: Palette) -> El {
    let k = kit_for(p);
    Keybind::new(keys).build(&k)
}

/// Wrap any scrollable container with Rune Kit's live-driven native scroll bar.
pub fn with_scroll_bar(viewport: El, p: Palette) -> El {
    let k = kit_for(p);
    viewport.scroll_bar(&k)
}

/// Single-line Outlined Text Field with Rune Kit tokens and accessible caret/focus ring.
pub fn text_field(
    edit: &TextEdit,
    key: impl Into<String>,
    label: impl Into<String>,
    placeholder: &str,
    p: Palette,
    enabled: bool,
    on_edit: impl Fn(&mut State) -> &mut TextEdit + 'static,
) -> El {
    let k = kit_for(p);
    let mut field = text_input(edit, type_::BODY)
        .key(key.into())
        .label(label.into())
        .disabled(!enabled)
        .single_line()
        .h(38.)
        .color(p.on_surface)
        .caret(p.primary, k.selection())
        .fill(p.surface_container_lowest)
        .border(1., p.outline)
        .focus_border(k.c.border_focus)
        .radius(10.)
        .px(12.)
        .py(7.)
        .w_full()
        .on_edit(on_edit);
    if !placeholder.is_empty() {
        field = field.placeholder(placeholder, p.on_surface_variant);
    }
    field
}

/// Multi-line Outlined Text Area.
pub fn multiline_field(
    edit: &TextEdit,
    key: impl Into<String>,
    label: impl Into<String>,
    p: Palette,
    enabled: bool,
    on_edit: impl Fn(&mut State) -> &mut TextEdit + 'static,
) -> El {
    let k = kit_for(p);
    text_input(edit, type_::BODY)
        .key(key.into())
        .label(label.into())
        .disabled(!enabled)
        .min_h(76.)
        .color(p.on_surface)
        .caret(p.primary, k.selection())
        .fill(p.surface_container_lowest)
        .border(1., p.outline)
        .focus_border(k.c.border_focus)
        .radius(10.)
        .px(12.)
        .py(8.)
        .w_full()
        .on_edit(on_edit)
}

/// Classify status text for semantic banner styling and screen-reader priority.
pub fn is_error_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("failed")
        || lower.contains("could not")
        || lower.contains("invalid")
        || lower.contains("error")
        || lower.contains("disconnected")
        || lower.contains("unavailable")
        || lower.contains("outside the managed library")
        || lower.contains("must be")
        || lower.contains("enter ")
        || lower.contains("no results")
        || lower.contains("not found")
        || lower.contains("stopped at")
}

/// Semantic status/feedback banner for the bottom of any screen, with a live
/// [`rune_kit::Loader`] spinner when a background job is running.
pub fn status_banner(message: &str, busy: bool, p: Palette) -> El {
    let k = kit_for(p);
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
    let mut content = row().w_full().center_y().gap(8.);
    if busy {
        content = content.child(Loader::new().size(15.).color(fg).build(&k));
    }
    content = content.child(
        text(message.to_owned())
            .font(TextStyle::new(13., 500.))
            .color(fg)
            .wrap()
            .grow(1.),
    );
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
        .scroll_bar(&k)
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
    fn material_design_palettes_meet_wcag_aa_contrast_in_light_and_dark() {
        for dark in [false, true] {
            let p = palette(dark);
            let k = kit_for(p);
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
