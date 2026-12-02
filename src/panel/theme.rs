//! The Doloris and Sumimi palettes from the Uika canon.

pub use crate::config::PanelTheme;
use eframe::egui::{self, style, vec2, Color32, CornerRadius, CursorIcon, Shadow, Stroke};

macro_rules! palettes {
    ($($token:ident: $dark:literal, $light:literal;)*) => {
        #[derive(Clone, Copy, Debug)]
        pub struct Palette {
            $(pub $token: Color32,)*
        }

        pub const DARK: Palette = Palette { $($token: rgb($dark),)* };
        pub const LIGHT: Palette = Palette { $($token: rgb($light),)* };
    };
}

palettes! {
    bg_deepest: 0x060509, 0xf2ede2;
    bg_ground: 0x0b0913, 0xf7f3ea;
    bg_panel: 0x14101c, 0xfffdf8;
    bg_panel_2: 0x1a1424, 0xf6f1e6;
    bg_input: 0x0e0b16, 0xefe9db;
    line: 0x2e2440, 0xd9cfae;
    line_subtle: 0x221a30, 0xe8dfc8;
    line_strong: 0x3c2f52, 0xc2b184;
    gold: 0xbb9955, 0xa37f2e;
    gold_bright: 0xd8b878, 0x8a6a20;
    gold_dim: 0x7d6738, 0xbfa467;
    lavender: 0xa497d6, 0x6f5faa;
    text: 0xd8d4ce, 0x37302a;
    text_bright: 0xe9e4da, 0x241f18;
    muted: 0x97908f, 0x6f665b;
    lining: 0xa2434d, 0x9c3f47;
    wine: 0x881144, 0x6b2a3d;
}

pub const RADIUS_SM: u8 = 4;
pub const RADIUS_MD: u8 = 6;

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub fn palette(theme: PanelTheme) -> &'static Palette {
    match theme {
        PanelTheme::Dark => &DARK,
        PanelTheme::Light => &LIGHT,
    }
}

pub fn visuals(theme: PanelTheme) -> egui::Visuals {
    let p = palette(theme);
    let widget = |fill, line, text| style::WidgetVisuals {
        bg_fill: fill,
        weak_bg_fill: fill,
        bg_stroke: Stroke::new(1.0_f32, line),
        corner_radius: CornerRadius::same(RADIUS_SM),
        fg_stroke: Stroke::new(1.0_f32, text),
        expansion: 0.0,
    };
    egui::Visuals {
        dark_mode: theme == PanelTheme::Dark,
        widgets: style::Widgets {
            noninteractive: widget(p.bg_panel, p.line_subtle, p.text),
            inactive: widget(p.bg_panel, p.line, p.text),
            hovered: widget(p.bg_panel_2, p.line_strong, p.text_bright),
            active: widget(p.bg_panel_2, p.gold_dim, p.text_bright),
            open: widget(p.bg_panel_2, p.line_strong, p.text_bright),
        },
        selection: style::Selection {
            bg_fill: p.bg_panel_2,
            stroke: Stroke::new(1.0_f32, p.text_bright),
        },
        hyperlink_color: p.text,
        faint_bg_color: p.bg_panel_2,
        extreme_bg_color: p.bg_input,
        code_bg_color: p.bg_input,
        warn_fg_color: p.text_bright,
        error_fg_color: p.text_bright,
        window_corner_radius: CornerRadius::same(RADIUS_MD),
        menu_corner_radius: CornerRadius::same(RADIUS_MD),
        window_shadow: Shadow::NONE,
        popup_shadow: Shadow::NONE,
        window_fill: p.bg_panel,
        window_stroke: Stroke::new(1.0_f32, p.line),
        panel_fill: p.bg_ground,
        text_cursor: style::TextCursorStyle {
            stroke: Stroke::new(1.0_f32, p.text_bright),
            ..Default::default()
        },
        interact_cursor: Some(CursorIcon::PointingHand),
        ..egui::Visuals::dark()
    }
}

pub fn apply(ctx: &egui::Context, theme: PanelTheme) {
    ctx.set_theme(match theme {
        PanelTheme::Dark => egui::Theme::Dark,
        PanelTheme::Light => egui::Theme::Light,
    });
    ctx.set_visuals(visuals(theme));
    ctx.style_mut(|style| {
        style.spacing.item_spacing = vec2(8.0, 6.0);
        style.spacing.button_padding = vec2(12.0, 6.0);
        style.spacing.interact_size.y = 32.0;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(color: Color32) -> f64 {
        let linear = |channel: u8| {
            let srgb = f64::from(channel) / 255.0;
            if srgb <= 0.04045 {
                srgb / 12.92
            } else {
                ((srgb + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(color.r()) + 0.7152 * linear(color.g()) + 0.0722 * linear(color.b())
    }

    #[test]
    fn text_tokens_meet_wcag_aa_on_panel_surfaces() {
        for p in [DARK, LIGHT] {
            for fg in [p.text, p.text_bright, p.muted, p.lavender] {
                for bg in [p.bg_ground, p.bg_panel, p.bg_panel_2] {
                    let a = luminance(fg);
                    let b = luminance(bg);
                    let contrast = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                    assert!(contrast >= 4.5, "{fg:?} on {bg:?}: {contrast:.2}:1");
                }
            }
        }
    }
}
