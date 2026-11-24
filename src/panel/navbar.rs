//! Borderless navbar and its viewport interactions.

use super::theme::{Palette, RADIUS_SM};
use eframe::egui::{
    self, pos2, vec2, Color32, CursorIcon, Event, FontId, Frame, Key, KeyboardShortcut, Modifiers,
    PointerButton, Rect, Sense, Stroke, StrokeKind, TextureId, TopBottomPanel, Ui, Vec2,
    ViewportCommand, WidgetInfo, WidgetType,
};

pub const HEIGHT: f32 = 44.0;
pub const HORIZONTAL_PADDING: f32 = 12.0;
pub const LOGO_SIZE: f32 = 20.0;
pub const TAB_HEIGHT: f32 = 32.0;
pub const TAB_PADDING: f32 = 12.0;
pub const CONTROL_WIDTH: f32 = 36.0;
pub const CONTROL_HEIGHT: f32 = 32.0;
pub const RESIZE_MARGIN: f32 = 6.0;
const GAP: f32 = 4.0;
const BRAND_GAP: f32 = 8.0;
const TAB_GAP: f32 = 10.0;
const NAME: &str = "Arkos";
const MAXIMIZE_FRAME_BUDGET: u8 = 8;
const CLOSE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Q);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Tab {
    #[default]
    Treemap,
    Search,
    Stats,
    Settings,
}

impl Tab {
    pub const ALL: [Self; 4] = [Self::Treemap, Self::Search, Self::Stats, Self::Settings];

    pub fn label(self) -> &'static str {
        match self {
            Self::Treemap => "Treemap",
            Self::Search => "Search",
            Self::Stats => "Stats",
            Self::Settings => "Settings",
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct NavbarState {
    pub tab: Tab,
    pub maximized: bool,
    pending_maximize: Option<(bool, u8)>,
    pending_inner_size: Option<Vec2>,
}

impl NavbarState {
    pub(crate) fn new(tab: Tab, maximized: bool) -> Self {
        Self {
            tab,
            maximized,
            ..Self::default()
        }
    }

    pub(crate) fn sync_viewport(&mut self, ctx: &egui::Context) {
        if ctx.output(|output| output.num_completed_passes != 0) {
            return;
        }
        let observed = ctx.input(|input| input.viewport().maximized);
        if let Some((target, frames_left)) = &mut self.pending_maximize {
            if observed != Some(*target) && *frames_left > 1 {
                *frames_left -= 1;
                ctx.request_repaint();
                return;
            }
            self.pending_maximize = None;
        }
        if let Some(maximized) = observed {
            self.maximized = maximized;
        }
        if !self.maximized {
            if let Some(size) = self.pending_inner_size.take() {
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
            }
        }
    }

    pub(crate) fn set_preset(&mut self, ctx: &egui::Context, maximized: bool, size: Vec2) {
        self.pending_inner_size = (!maximized).then_some(size);
        if maximized != self.maximized {
            self.set_maximized(ctx, maximized);
        } else if self.pending_maximize.is_none() && !maximized {
            self.pending_inner_size = None;
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
        }
    }

    pub(crate) fn can_move_or_resize(&self) -> bool {
        !self.maximized && self.pending_maximize.is_none()
    }

    fn set_maximized(&mut self, ctx: &egui::Context, target: bool) {
        if target {
            self.pending_inner_size = None;
        }
        self.maximized = target;
        self.pending_maximize = Some((target, MAXIMIZE_FRAME_BUDGET));
        ctx.send_viewport_cmd(ViewportCommand::Maximized(target));
        ctx.request_repaint();
    }
}

#[derive(Clone, Copy, Debug)]
pub struct NavbarLayout {
    pub navbar_rect: Rect,
    pub logo_rect: Rect,
    pub name_rect: Rect,
    pub tab_rects: [Rect; 4],
    pub drag_rect: Rect,
    pub control_rects: [Rect; 3],
    pub separator_rect: Rect,
    pub horizontal_overflow: f32,
}

pub fn show(
    ctx: &egui::Context,
    palette: &Palette,
    logo: TextureId,
    state: &mut NavbarState,
) -> NavbarLayout {
    shortcuts(ctx, state);
    TopBottomPanel::top("arkos-navbar")
        .exact_height(HEIGHT)
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::NONE.fill(palette.bg_panel))
        .show(ctx, |ui| draw(ui, palette, logo, state))
        .inner
}

fn draw(ui: &Ui, p: &Palette, logo: TextureId, state: &mut NavbarState) -> NavbarLayout {
    let navbar_rect = ui.max_rect();
    let center = navbar_rect.center().y;
    let start = navbar_rect.left() + HORIZONTAL_PADDING;
    let logo_rect = Rect::from_min_size(
        pos2(start, center - LOGO_SIZE * 0.5),
        vec2(LOGO_SIZE, LOGO_SIZE),
    );
    let painter = ui.painter();
    painter.image(
        logo,
        logo_rect,
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
        Color32::WHITE,
    );
    let name = painter.layout_no_wrap(NAME.into(), FontId::proportional(15.0), p.text_bright);
    let name_rect = Rect::from_min_size(
        pos2(logo_rect.right() + BRAND_GAP, center - name.size().y * 0.5),
        name.size(),
    );
    painter.galley(name_rect.min, name, p.text_bright);

    let right = navbar_rect.right() - HORIZONTAL_PADDING;
    let controls_start = right - 3.0 * CONTROL_WIDTH - 2.0 * GAP;
    let control_rects = std::array::from_fn(|index| {
        Rect::from_min_size(
            pos2(
                controls_start + index as f32 * (CONTROL_WIDTH + GAP),
                center - CONTROL_HEIGHT * 0.5,
            ),
            vec2(CONTROL_WIDTH, CONTROL_HEIGHT),
        )
    });

    let tabs_start = name_rect.right() + TAB_GAP;
    let labels = Tab::ALL.map(|tab| {
        painter.layout_no_wrap(
            tab.label().into(),
            FontId::proportional(14.0),
            Color32::PLACEHOLDER,
        )
    });
    let label_widths = labels.each_ref().map(|label| label.size().x.ceil());
    let label_width = label_widths.iter().sum::<f32>();
    let tab_count = Tab::ALL.len() as f32;
    let tabs_width = (controls_start - tabs_start).max(0.0);
    let tab_gap = GAP.min(tabs_width / (tab_count - 1.0));
    let button_width = (tabs_width - tab_gap * (tab_count - 1.0)).max(0.0);
    let padding = ((button_width - label_width) / (2.0 * tab_count)).clamp(0.0, TAB_PADDING);
    let label_scale = (button_width / label_width).min(1.0);
    let mut x = tabs_start.min(controls_start);
    let tabs = std::array::from_fn(|index| {
        let tab = Tab::ALL[index];
        let width = label_widths[index] * label_scale + 2.0 * padding;
        let rect = Rect::from_min_size(
            pos2(x, center - TAB_HEIGHT * 0.5),
            vec2(width.min((controls_start - x).max(0.0)), TAB_HEIGHT),
        );
        x = (rect.right() + tab_gap).min(controls_start);
        let response = ui
            .interact(rect, ui.id().with(tab.label()), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        if response.clicked() {
            state.tab = tab;
        }
        (tab, rect, &labels[index], response)
    });
    let tab_rects = tabs.map(|(tab, rect, label, response)| {
        let selected = state.tab == tab;
        response.widget_info(|| {
            WidgetInfo::selected(WidgetType::SelectableLabel, true, selected, tab.label())
        });
        let color = if selected {
            let fill = if ui.visuals().dark_mode {
                p.bg_panel_2
            } else {
                p.bg_ground
            };
            let line = if response.has_focus() {
                p.gold
            } else {
                p.gold_dim
            };
            painter.rect(
                rect,
                RADIUS_SM,
                fill,
                Stroke::new(1.0_f32, line),
                StrokeKind::Inside,
            );
            p.gold_bright
        } else {
            hover_background(ui, p, &response, RADIUS_SM);
            p.text
        };
        painter.with_clip_rect(rect).galley(
            rect.center() - label.size() * 0.5,
            label.clone(),
            color,
        );
        rect
    });

    let drag_rect = Rect::from_min_max(
        pos2(tab_rects[3].right(), navbar_rect.top()),
        pos2(controls_start, navbar_rect.bottom()),
    );
    let mut drag_hit = drag_rect;
    if state.can_move_or_resize() {
        drag_hit.min.y += RESIZE_MARGIN;
    }
    if drag_hit.is_positive() {
        let drag = ui.interact(drag_hit, ui.id().with("drag"), Sense::click_and_drag());
        if drag.double_clicked_by(PointerButton::Primary) {
            state.set_maximized(ui.ctx(), !state.maximized);
        } else if state.can_move_or_resize() && drag.drag_started_by(PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        }
    }

    let (maximize_label, maximize_tip) = if state.maximized {
        ("Restore", "Restore (F11)")
    } else {
        ("Maximize", "Maximize (F11)")
    };
    let tooltips = ["Minimize", maximize_tip, "Close (Ctrl+Q)"];
    let labels = ["Minimize", maximize_label, "Close"];
    for (index, ((rect, label), tooltip)) in control_rects
        .into_iter()
        .zip(labels)
        .zip(tooltips)
        .enumerate()
    {
        let response = ui
            .interact(rect, ui.id().with(("control", index)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(tooltip);
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
        hover_background(ui, p, &response, RADIUS_SM);
        draw_control(ui, rect, index, state.maximized, p.text_bright);
        if response.clicked() {
            match index {
                0 => ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true)),
                1 => state.set_maximized(ui.ctx(), !state.maximized),
                _ => ui.ctx().send_viewport_cmd(ViewportCommand::Close),
            }
        }
    }

    let separator_rect = Rect::from_min_max(
        pos2(
            navbar_rect.left(),
            navbar_rect.bottom() - 1.0 / ui.pixels_per_point(),
        ),
        navbar_rect.max,
    );
    painter.rect_filled(separator_rect, 0, p.line);
    let horizontal_overflow = [logo_rect, name_rect, drag_rect]
        .into_iter()
        .chain(tab_rects)
        .chain(control_rects)
        .fold(0.0_f32, |overflow, rect| {
            overflow
                .max(navbar_rect.left() - rect.left())
                .max(rect.right() - navbar_rect.right())
        });
    debug_assert!(tab_rects[3].right() <= control_rects[0].left());
    NavbarLayout {
        navbar_rect,
        logo_rect,
        name_rect,
        tab_rects,
        drag_rect,
        control_rects,
        separator_rect,
        horizontal_overflow,
    }
}

fn hover_background(ui: &Ui, p: &Palette, response: &egui::Response, radius: u8) {
    if response.hovered() || response.has_focus() || response.is_pointer_button_down_on() {
        ui.painter().rect(
            response.rect,
            radius,
            p.bg_panel_2,
            Stroke::new(1.0_f32, p.line_strong),
            StrokeKind::Inside,
        );
    }
}

fn draw_control(ui: &Ui, rect: Rect, index: usize, maximized: bool, color: Color32) {
    let painter = ui.painter();
    let center = rect.center();
    let stroke = Stroke::new(1.0_f32, color);
    let glyph = Rect::from_center_size(center, vec2(10.0, 10.0));
    match index {
        0 => painter.hline(glyph.x_range(), center.y + 2.5, stroke),
        1 if maximized => {
            let front = Rect::from_min_max(center + vec2(-5.0, -2.0), center + vec2(2.0, 5.0));
            painter.rect_stroke(front, 0, stroke, StrokeKind::Inside);
            painter.line(
                vec![
                    center + vec2(-2.0, -2.0),
                    center + vec2(-2.0, -5.0),
                    center + vec2(5.0, -5.0),
                    center + vec2(5.0, 2.0),
                    center + vec2(2.0, 2.0),
                ],
                stroke,
            )
        }
        1 => painter.rect_stroke(glyph, 0, stroke, StrokeKind::Inside),
        _ => {
            painter.line_segment([glyph.left_top(), glyph.right_bottom()], stroke);
            painter.line_segment([glyph.right_top(), glyph.left_bottom()], stroke)
        }
    };
}

fn shortcuts(ctx: &egui::Context, state: &mut NavbarState) {
    let (mut maximize, mut close) = (false, false);
    ctx.input_mut(|input| {
        input.events.retain(|event| match *event {
            Event::Key {
                key: Key::F11,
                pressed: true,
                repeat,
                modifiers,
                ..
            } if modifiers.is_none() => {
                maximize |= !repeat;
                false
            }
            Event::Key {
                key: Key::Q,
                pressed: true,
                repeat,
                modifiers,
                ..
            } if modifiers.matches_exact(CLOSE.modifiers)
                || modifiers.matches_exact(Modifiers::CTRL)
                || modifiers.matches_exact(Modifiers::MAC_CMD) =>
            {
                close |= !repeat;
                false
            }
            _ => true,
        });
    });
    if maximize {
        state.set_maximized(ctx, !state.maximized);
    }
    if close {
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn viewport_frame(
        ctx: &egui::Context,
        maximized: Option<bool>,
        draw: impl FnMut(&egui::Context),
    ) -> Vec<ViewportCommand> {
        let mut input = egui::RawInput::default();
        input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .maximized = maximized;
        ctx.run(input, draw).viewport_output[&egui::ViewportId::ROOT]
            .commands
            .clone()
    }

    #[test]
    fn preset_waits_for_the_window_to_restore_before_resizing() {
        let ctx = egui::Context::default();
        let mut state = NavbarState::new(Tab::Settings, true);
        let size = vec2(680.0, 480.0);
        let commands = viewport_frame(&ctx, Some(true), |ctx| state.set_preset(ctx, false, size));
        assert_eq!(commands, [ViewportCommand::Maximized(false)]);
        assert!(!state.can_move_or_resize());

        let stale = viewport_frame(&ctx, Some(true), |ctx| state.sync_viewport(ctx));
        assert!(stale.is_empty());
        assert!(!state.maximized);
        assert!(!state.can_move_or_resize());

        let restored = viewport_frame(&ctx, Some(false), |ctx| state.sync_viewport(ctx));
        assert_eq!(restored, [ViewportCommand::InnerSize(size)]);
        assert!(state.can_move_or_resize());
        assert!(viewport_frame(&ctx, Some(false), |ctx| state.sync_viewport(ctx)).is_empty());
    }

    #[test]
    fn stale_maximize_state_wins_only_after_the_frame_budget() {
        let ctx = egui::Context::default();
        let mut state = NavbarState::default();
        assert_eq!(
            viewport_frame(&ctx, Some(false), |ctx| state.set_maximized(ctx, true)),
            [ViewportCommand::Maximized(true)]
        );
        for _ in 1..MAXIMIZE_FRAME_BUDGET {
            assert!(viewport_frame(&ctx, Some(false), |ctx| state.sync_viewport(ctx)).is_empty());
            assert!(state.maximized);
        }
        assert!(viewport_frame(&ctx, Some(false), |ctx| state.sync_viewport(ctx)).is_empty());
        assert!(state.can_move_or_resize());
    }
}
