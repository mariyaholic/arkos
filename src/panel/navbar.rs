//! Borderless navbar and its viewport interactions.

use super::theme::{Palette, RADIUS_SM};
use eframe::egui::{
    self, pos2, vec2, Color32, CursorIcon, Event, FontId, Frame, Key, Modifiers, PointerButton,
    Rect, ResizeDirection, Sense, Stroke, StrokeKind, TextureId, TopBottomPanel, Ui, Vec2,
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
const CLOSE_MODIFIERS: [Modifiers; 3] = [Modifiers::COMMAND, Modifiers::CTRL, Modifiers::MAC_CMD];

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
        if self.pending_maximize.is_none() && self.maximized {
            self.pending_inner_size = None;
        }
        if let Some(size) = self.pending_inner_size.filter(|_| !self.maximized) {
            self.pending_inner_size = None;
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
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
    let bounds =
        |x, size: Vec2| Rect::from_min_size(pos2(x, navbar_rect.center().y - size.y * 0.5), size);
    let painter = ui.painter();
    let logo_rect = bounds(
        navbar_rect.left() + HORIZONTAL_PADDING,
        Vec2::splat(LOGO_SIZE),
    );
    let uv = Rect::from_min_size(egui::Pos2::ZERO, Vec2::splat(1.0));
    painter.image(logo, logo_rect, uv, Color32::WHITE);
    let name = painter.layout_no_wrap(NAME.into(), FontId::proportional(15.0), p.text_bright);
    let name_rect = bounds(logo_rect.right() + BRAND_GAP, name.size());
    painter.galley(name_rect.min, name, p.text_bright);

    let controls_start = navbar_rect.right() - HORIZONTAL_PADDING - 3.0 * CONTROL_WIDTH - 2.0 * GAP;
    let control_rects = std::array::from_fn(|index| {
        bounds(
            controls_start + index as f32 * (CONTROL_WIDTH + GAP),
            vec2(CONTROL_WIDTH, CONTROL_HEIGHT),
        )
    });
    let tabs_start = name_rect.right() + TAB_GAP;
    let font = FontId::proportional(14.0);
    let labels = Tab::ALL
        .map(|tab| painter.layout_no_wrap(tab.label().into(), font.clone(), Color32::PLACEHOLDER));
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
        let rect = bounds(
            x,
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
        let (fill, color) = if selected {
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
            (Some((fill, line)), p.gold_bright)
        } else {
            (hover_style(p, &response), p.text)
        };
        paint_button(ui, rect, fill);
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

    let maximize = if state.maximized {
        ("Restore", "Restore (F11)")
    } else {
        ("Maximize", "Maximize (F11)")
    };
    let controls = [
        ("Minimize", "Minimize"),
        maximize,
        ("Close", "Close (Ctrl+Q)"),
    ];
    for (index, (rect, (label, tooltip))) in control_rects.into_iter().zip(controls).enumerate() {
        let response = ui
            .interact(rect, ui.id().with(("control", index)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(tooltip);
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
        paint_button(ui, rect, hover_style(p, &response));
        draw_control(ui, rect, index, state.maximized, p.text_bright);
        if response.clicked() {
            match index {
                0 => ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true)),
                1 => state.set_maximized(ui.ctx(), !state.maximized),
                _ => ui.ctx().send_viewport_cmd(ViewportCommand::Close),
            }
        }
    }

    let thickness = 1.0 / ui.pixels_per_point();
    let separator_rect = Rect::from_min_max(
        navbar_rect.left_bottom() - vec2(0.0, thickness),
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

pub(crate) fn resize_edges(ctx: &egui::Context, navbar: &NavbarLayout, state: &NavbarState) {
    if !state.can_move_or_resize()
        || ctx.is_using_pointer()
        || ctx.dragged_id().is_some()
        || egui::Popup::is_any_open(ctx)
    {
        return;
    }
    let edge = ctx.viewport_rect();
    let inner = edge.shrink(RESIZE_MARGIN);
    let pos = ctx
        .pointer_latest_pos()
        .filter(|&pos| edge.contains(pos) && !inner.contains(pos));
    let Some(pos) = pos else { return };
    if navbar
        .tab_rects
        .iter()
        .chain(&navbar.control_rects)
        .any(|r| r.contains(pos))
    {
        return;
    }
    let (left, right) = (pos.x < inner.left(), pos.x > inner.right());
    let (top, bottom) = (pos.y < inner.top(), pos.y > inner.bottom());
    use CursorIcon::{ResizeHorizontal, ResizeNeSw, ResizeNwSe, ResizeVertical};
    use ResizeDirection::*;
    let (direction, cursor) = match (top, bottom, left, right) {
        (true, _, true, _) => (NorthWest, ResizeNwSe),
        (true, _, _, true) => (NorthEast, ResizeNeSw),
        (_, true, true, _) => (SouthWest, ResizeNeSw),
        (_, true, _, true) => (SouthEast, ResizeNwSe),
        (true, _, _, _) => (North, ResizeVertical),
        (_, true, _, _) => (South, ResizeVertical),
        (_, _, true, _) => (West, ResizeHorizontal),
        (_, _, _, true) => (East, ResizeHorizontal),
        _ => return,
    };
    ctx.set_cursor_icon(cursor);
    if ctx.input(|input| input.pointer.button_pressed(PointerButton::Primary)) {
        ctx.send_viewport_cmd(ViewportCommand::BeginResize(direction));
    }
}

fn hover_style(p: &Palette, response: &egui::Response) -> Option<(Color32, Color32)> {
    (response.hovered() || response.has_focus() || response.is_pointer_button_down_on())
        .then_some((p.bg_panel_2, p.line_strong))
}

fn paint_button(ui: &Ui, rect: Rect, style: Option<(Color32, Color32)>) {
    if let Some((fill, line)) = style {
        ui.painter().rect(
            rect,
            RADIUS_SM,
            fill,
            Stroke::new(1.0_f32, line),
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
            let back = [
                (-2.0, -2.0),
                (-2.0, -5.0),
                (5.0, -5.0),
                (5.0, 2.0),
                (2.0, 2.0),
            ];
            painter.line(back.map(|(x, y)| center + vec2(x, y)).to_vec(), stroke)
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
        input.events.retain(|event| {
            let Event::Key {
                key,
                pressed: true,
                repeat,
                modifiers,
                ..
            } = *event
            else {
                return true;
            };
            let action = match key {
                Key::F11 if modifiers.is_none() => &mut maximize,
                Key::Q
                    if CLOSE_MODIFIERS
                        .iter()
                        .any(|&binding| modifiers.matches_exact(binding)) =>
                {
                    &mut close
                }
                _ => return true,
            };
            *action |= !repeat;
            false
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
        let root = egui::ViewportId::ROOT;
        let mut input = egui::RawInput::default();
        input.viewports.entry(root).or_default().maximized = maximized;
        ctx.run(input, draw)
            .viewport_output
            .remove(&root)
            .unwrap()
            .commands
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

    #[test]
    fn an_expired_restore_drops_the_preset_size_before_a_manual_restore() {
        let ctx = egui::Context::default();
        let mut state = NavbarState::new(Tab::Settings, true);
        assert_eq!(
            viewport_frame(&ctx, Some(true), |ctx| {
                state.set_preset(ctx, false, vec2(680.0, 480.0));
            }),
            [ViewportCommand::Maximized(false)]
        );
        for _ in 0..MAXIMIZE_FRAME_BUDGET {
            assert!(viewport_frame(&ctx, Some(true), |ctx| state.sync_viewport(ctx)).is_empty());
        }
        assert!(state.maximized);
        assert!(viewport_frame(&ctx, Some(false), |ctx| state.sync_viewport(ctx)).is_empty());
        assert!(state.can_move_or_resize());
    }
}
