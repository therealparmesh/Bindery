//! Material Design 3 color palette, typography, and accessible interactive primitives
//! shared across every Calibre Rune desktop screen.

use crate::State;
use rune::{
    Color, El, ScrollSpec, TextEdit, Tx, col, el, row, text, text_input,
    tok::{TextStyle, type_},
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

/// Construct a Rune linear-sRGB [`Color`] from a Material Design hex color (`0xRRGGBB`).
#[inline]
pub fn hex(rgb: u32) -> Color {
    Color {
        r: srgb_channel(((rgb >> 16) & 0xFF) as u8),
        g: srgb_channel(((rgb >> 8) & 0xFF) as u8),
        b: srgb_channel((rgb & 0xFF) as u8),
        a: 1.0,
    }
}

/// Complete Material Design 3 tonal color scheme (Editorial Indigo seed `#3B5BA9`).
#[derive(Clone, Copy, Debug)]
pub struct Palette {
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
    pub primary_hover: Color,
    pub primary_press: Color,
    pub primary_container: Color,
    pub on_primary_container: Color,
    pub secondary_container: Color,
    pub on_secondary_container: Color,
    pub secondary_hover: Color,
    pub secondary_press: Color,
    pub tertiary_container: Color,
    pub on_tertiary_container: Color,
    pub error: Color,
    pub on_error: Color,
    pub error_hover: Color,
    pub error_container: Color,
    pub on_error_container: Color,
    pub success_container: Color,
    pub on_success_container: Color,
    pub shadow: Color,
}

pub fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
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
            primary_hover: hex(0xC5D4FF),
            primary_press: hex(0x9BB5FF),
            primary_container: hex(0x21428F),
            on_primary_container: hex(0xDAE2FF),
            secondary_container: hex(0x3E4659),
            on_secondary_container: hex(0xDDE2F9),
            secondary_hover: hex(0x4A5368),
            secondary_press: hex(0x333A4B),
            tertiary_container: hex(0x553F5D),
            on_tertiary_container: hex(0xF7D8FF),
            error: hex(0xFFB4AB),
            on_error: hex(0x690005),
            error_hover: hex(0xFFC8C1),
            error_container: hex(0x93000A),
            on_error_container: hex(0xFFDAD6),
            success_container: hex(0x00522A),
            on_success_container: hex(0xC8F2D3),
            shadow: Color::BLACK.alpha(0.32),
        }
    } else {
        Palette {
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
            primary_hover: hex(0x314E94),
            primary_press: hex(0x27407D),
            primary_container: hex(0xDAE2FF),
            on_primary_container: hex(0x001946),
            secondary_container: hex(0xDDE2F9),
            on_secondary_container: hex(0x141B2C),
            secondary_hover: hex(0xD0D7F2),
            secondary_press: hex(0xC2CBEB),
            tertiary_container: hex(0xF7D8FF),
            on_tertiary_container: hex(0x27132F),
            error: hex(0xBA1A1A),
            on_error: hex(0xFFFFFF),
            error_hover: hex(0x9E1414),
            error_container: hex(0xFFDAD6),
            on_error_container: hex(0x410002),
            success_container: hex(0xC8F2D3),
            on_success_container: hex(0x00210E),
            shadow: Color::BLACK.alpha(0.08),
        }
    }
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
    el().h(1.).w_full().fill(p.outline_variant)
}

pub fn subtle_divider(p: Palette) -> El {
    el().h(1.).w_full().fill(p.outline_variant.alpha(0.5))
}

pub fn v_divider(p: Palette) -> El {
    el().w(1.).h(20.).fill(p.outline_variant)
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
    row().px(8.).py(2.).radius(6.).fill(fill).center().child(
        text(label.into())
            .font(TextStyle::new(11.5, 620.))
            .color(fg),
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

struct ButtonStyle {
    fill: Color,
    fg: Color,
    border: Option<Color>,
    hover: Color,
    press: Color,
    radius: f32,
    height: f32,
    px: f32,
}

fn interactive_button(
    key: &str,
    label: &str,
    style: ButtonStyle,
    p: Palette,
    enabled: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let mut item = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .focus_highlight(p.primary)
        .h(style.height)
        .px(style.px)
        .center()
        .radius(style.radius)
        .fill(style.fill)
        .child(
            text(label.to_owned())
                .font(TextStyle::new(13., 580.))
                .color(style.fg),
        );
    if let Some(bc) = style.border {
        item = item.border(1., bc);
    }
    if enabled {
        item.hover(style.hover)
            .press_fill(style.press)
            .press_scale(0.985)
            .on_press_tx(action)
    } else {
        item.disabled(true).opacity(0.42)
    }
}

/// Material Design 3 Filled Primary Button (high emphasis — single primary action per view).
pub fn filled_button(
    key: &str,
    label: &str,
    p: Palette,
    enabled: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    interactive_button(
        key,
        label,
        ButtonStyle {
            fill: p.primary,
            fg: p.on_primary,
            border: None,
            hover: p.primary_hover,
            press: p.primary_press,
            radius: 18.,
            height: 36.,
            px: 16.,
        },
        p,
        enabled,
        action,
    )
}

/// Material Design 3 Filled Tonal Button (medium emphasis — key secondary actions).
pub fn tonal_button(
    key: &str,
    label: &str,
    p: Palette,
    enabled: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    interactive_button(
        key,
        label,
        ButtonStyle {
            fill: p.secondary_container,
            fg: p.on_secondary_container,
            border: None,
            hover: p.secondary_hover,
            press: p.secondary_press,
            radius: 18.,
            height: 34.,
            px: 14.,
        },
        p,
        enabled,
        action,
    )
}

/// Material Design 3 Outlined Button (standard emphasis — default utility/secondary button).
pub fn button(
    key: &str,
    label: &str,
    p: Palette,
    enabled: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    interactive_button(
        key,
        label,
        ButtonStyle {
            fill: p.surface_container_lowest,
            fg: p.on_surface,
            border: Some(p.outline_variant),
            hover: p.surface_container_high,
            press: p.surface_container_highest,
            radius: 10.,
            height: 34.,
            px: 12.,
        },
        p,
        enabled,
        action,
    )
}

/// Material Design 3 Destructive / Error Button.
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
    let style = if solid {
        ButtonStyle {
            fill: p.error,
            fg: p.on_error,
            border: None,
            hover: p.error_hover,
            press: p.error,
            radius: 18.,
            height: 34.,
            px: 14.,
        }
    } else {
        ButtonStyle {
            fill: p.error_container,
            fg: p.on_error_container,
            border: Some(p.error.alpha(0.35)),
            hover: p.error_container,
            press: p.error_container,
            radius: 10.,
            height: 34.,
            px: 12.,
        }
    };
    interactive_button(key, label, style, p, enabled, action)
}

/// Material Design 3 Navigation Pill for top bar and section tabs.
pub fn nav_button(
    key: &str,
    label: &str,
    active: bool,
    p: Palette,
    enabled: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let (fill, fg, hover, press) = if active {
        (
            p.primary_container,
            p.on_primary_container,
            p.primary_container,
            p.primary_container,
        )
    } else {
        (
            Color::TRANSPARENT,
            p.on_surface_variant,
            p.surface_container_high,
            p.surface_container_highest,
        )
    };
    interactive_button(
        key,
        label,
        ButtonStyle {
            fill,
            fg,
            border: None,
            hover,
            press,
            radius: 18.,
            height: 34.,
            px: 14.,
        },
        p,
        enabled,
        action,
    )
}

/// Material Design 3 Navigation Drawer / Settings Sidebar item (full-width, left-aligned).
pub fn sidebar_item(
    key: &str,
    label: &str,
    active: bool,
    p: Palette,
    enabled: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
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
        .focusable(true)
        .focus_highlight(p.primary)
        .w_full()
        .h(36.)
        .px(12.)
        .center_y()
        .radius(10.)
        .fill(fill)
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

/// Material Design 3 Choice / Filter / Toggle Chip.
pub fn chip_button(
    key: &str,
    label: &str,
    selected: bool,
    p: Palette,
    enabled: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let (fill, fg, border, hover, press) = if selected {
        (
            p.primary_container,
            p.on_primary_container,
            Some(p.primary),
            p.primary_container,
            p.primary_container,
        )
    } else {
        (
            p.surface_container_lowest,
            p.on_surface,
            Some(p.outline_variant),
            p.surface_container_high,
            p.surface_container_highest,
        )
    };
    interactive_button(
        key,
        label,
        ButtonStyle {
            fill,
            fg,
            border,
            hover,
            press,
            radius: 8.,
            height: 32.,
            px: 11.,
        },
        p,
        enabled,
        action,
    )
}

/// Material Design 3 Single-line Outlined Text Field with accessible caret, selection, and focus ring.
pub fn text_field(
    edit: &TextEdit,
    key: impl Into<String>,
    label: impl Into<String>,
    placeholder: &str,
    p: Palette,
    enabled: bool,
    on_edit: impl Fn(&mut State) -> &mut TextEdit + 'static,
) -> El {
    let mut field = text_input(edit, type_::BODY)
        .key(key.into())
        .label(label.into())
        .disabled(!enabled)
        .single_line()
        .h(38.)
        .color(p.on_surface)
        .caret(p.primary, p.primary_container)
        .fill(p.surface_container_lowest)
        .border(1., p.outline)
        .focus_border(p.primary)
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

/// Material Design 3 Multi-line Outlined Text Area.
pub fn multiline_field(
    edit: &TextEdit,
    key: impl Into<String>,
    label: impl Into<String>,
    p: Palette,
    enabled: bool,
    on_edit: impl Fn(&mut State) -> &mut TextEdit + 'static,
) -> El {
    text_input(edit, type_::BODY)
        .key(key.into())
        .label(label.into())
        .disabled(!enabled)
        .min_h(76.)
        .color(p.on_surface)
        .caret(p.primary, p.primary_container)
        .fill(p.surface_container_lowest)
        .border(1., p.outline)
        .focus_border(p.primary)
        .radius(10.)
        .px(12.)
        .py(8.)
        .w_full()
        .on_edit(on_edit)
}

/// Semantic Material Design 3 status/feedback banner for the bottom of any screen.
pub fn status_banner(message: &str, busy: bool, p: Palette) -> El {
    let lower = message.to_ascii_lowercase();
    let is_error = !busy
        && (lower.contains("failed")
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
            || lower.contains("stopped at"));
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
        .child(
            text(message.to_owned())
                .font(TextStyle::new(13., 500.))
                .color(fg)
                .wrap(),
        )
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
            let mode = if dark { "dark" } else { "light" };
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
