//! Read-only desktop views of the local Arkos ledger.

pub mod icon;
pub mod navbar;
pub mod theme;

use crate::alerts::{growth_alerts, previous_of, AlertOptions, AlertReport};
use crate::config::{Config, PanelTheme, WindowPreset};
use crate::db::{map_db_err, open_read, read_tx};
use crate::exit::{Error, Result};
use crate::fmt::{format_delta, format_size, SIZE_NOTE};
use crate::heat::{heat_map, HeatMap, MapColor, TileHeat, TypeGroup};
use crate::paths::{parent_dir, Paths};
use crate::search::{search_snapshot, SearchHit, SearchOptions};
use crate::stats::{query_stats, SnapshotStats};
use crate::top::require_complete_snapshot;
use crate::treemap::{self, DirRow};
use crate::update::{available_update, SemVer, UpdateState};
use eframe::egui::{
    self, vec2, Align2, Color32, CursorIcon, FontId, Frame, Key, PointerButton, Rect,
    ResizeDirection, Sense, Stroke, StrokeKind, TextStyle, TextWrapMode, Ui, ViewportCommand,
    WidgetText,
};
use eframe::icon_data::IconDataExt;
use navbar::{NavbarLayout, NavbarState, Tab};
use rusqlite::{params, Connection, Params, Row};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};
use theme::Palette;

const TITLE: &str = "Arkos";
const MAP_DEPTH: i32 = 4;
const MAP_DIR_LIMIT: usize = 2048;
/// Reads the largest folders up to a depth and row limit within a snapshot.
pub const MAP_QUERY: &str = "SELECT id, parent_id, path, name, depth, bytes FROM arkos_dirs
     WHERE snapshot_id = ?1 AND depth <= ?2 AND bytes > 0
     ORDER BY bytes DESC, depth ASC, id ASC LIMIT ?3";
const SEARCH_LIMIT: usize = 200;
const SCREENSHOT_TIMEOUT: Duration = Duration::from_secs(10);
const COLOR_TRANSITION: f64 = 0.12;

#[derive(Default)]
pub struct Options {
    pub theme: Option<PanelTheme>,
    pub preset: Option<WindowPreset>,
    pub snapshot: Option<i64>,
    pub tab: Tab,
    pub map_color: MapColor,
    pub screenshot: Option<PathBuf>,
}

pub fn run(paths: Paths, config: Config, options: Options) -> Result<()> {
    let panel = Panel::new(paths, config, options)?;
    if std::env::var_os("EFRAME_SCREENSHOT_TO").is_some() {
        return Err(Error::Input(
            "unset EFRAME_SCREENSHOT_TO and use arkos panel --screenshot for captures".into(),
        ));
    }
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(TITLE)
            .with_decorations(false)
            .with_resizable(true)
            .with_inner_size(size(panel.preset.dimensions()))
            .with_min_inner_size(size(WindowPreset::MIN_SIZE))
            .with_icon(icon::window_icon())
            .with_maximized(panel.nav.maximized)
            .with_taskbar(true)
            .with_transparent(false),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    let capture_result = panel.capture.as_ref().map(|capture| capture.result.clone());

    eframe::run_native(
        TITLE,
        native,
        Box::new(move |_cc| {
            #[cfg(windows)]
            let panel = Panel {
                window_icons: icon::WindowIcons::install(),
                ..panel
            };
            Ok(Box::new(panel))
        }),
    )
    .map_err(|error| Error::Io {
        context: "run desktop panel",
        source: io::Error::other(error.to_string()),
    })?;

    capture_result.map_or(Ok(()), |result| {
        result.take().unwrap_or_else(|| {
            Err(Error::Input(
                "the panel closed before the screenshot was captured".into(),
            ))
        })
    })
}

fn size((width, height): (f32, f32)) -> egui::Vec2 {
    vec2(width, height)
}

pub struct Panel {
    paths: Paths,
    config: Config,
    theme: PanelTheme,
    preset: WindowPreset,
    logo: Option<egui::TextureHandle>,
    nav: NavbarState,
    snapshots: Result<Vec<Snapshot>>,
    snapshot: SnapshotCache,
    map_color: MapColor,
    query: String,
    extension: String,
    preference_error: Option<Error>,
    update_state: Result<UpdateState>,
    capture: Option<Capture>,
    #[cfg(windows)]
    window_icons: Option<icon::WindowIcons>,
}

impl eframe::App for Panel {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.show(ctx);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::palette(self.theme)
            .bg_ground
            .to_normalized_gamma_f32()
    }

    #[cfg(windows)]
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.window_icons.take();
    }
}

impl Panel {
    pub fn new(paths: Paths, config: Config, options: Options) -> Result<Self> {
        let theme = options.theme.unwrap_or(config.panel_theme);
        let preset = options.preset.unwrap_or(config.window_preset);
        let mut snapshots = read_snapshots(&paths, &config);
        if let Some(id) = options.snapshot {
            let rows = snapshots?;
            if !rows.iter().any(|row| row.id == id) {
                return Err(missing_snapshot(id));
            }
            snapshots = Ok(rows);
        }
        let selected = options.snapshot.or_else(|| latest(&snapshots));
        let capture = options.screenshot.map(Capture::new).transpose()?;
        let update_state = UpdateState::load(UpdateState::path(&paths.home));
        Ok(Self {
            paths,
            config,
            theme,
            preset,
            logo: None,
            nav: NavbarState::new(options.tab, preset.starts_maximized()),
            snapshots,
            snapshot: SnapshotCache::new(selected),
            map_color: options.map_color,
            query: String::new(),
            extension: String::new(),
            preference_error: None,
            update_state,
            capture,
            #[cfg(windows)]
            window_icons: None,
        })
    }

    /// Draw the panel and return the bounds of its content area.
    pub fn show(&mut self, ctx: &egui::Context) -> Rect {
        let logo = self.logo.get_or_insert_with(|| {
            theme::apply(ctx, self.theme);
            icon::logo_texture(ctx)
        });
        self.nav.sync_viewport(ctx);
        let colors = theme::palette(self.theme);
        let previous_tab = self.nav.tab;
        let layout = navbar::show(ctx, colors, logo.id(), &mut self.nav);
        let tab = self.nav.tab;
        let frame = Frame::NONE.fill(colors.bg_ground).inner_margin(16);
        let content = egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            let selected = if tab == Tab::Settings {
                None
            } else {
                self.snapshot_picker(ui, colors)
            };
            match (tab, selected) {
                (Tab::Settings, _) => {
                    if previous_tab != tab {
                        self.refresh_update_state();
                    }
                    self.settings(ui, colors);
                }
                (Tab::Treemap, Some(id)) => self.treemap(ui, colors, id),
                (Tab::Search, Some(id)) => self.search(ui, colors, id),
                (Tab::Stats, Some(id)) => self.stats(ui, colors, id),
                _ => {}
            }
            ui.min_rect()
        });
        resize_edges(ctx, &layout, &self.nav);
        if let Some(capture) = &mut self.capture {
            capture.update(ctx);
        }
        content.inner
    }

    fn refresh_update_state(&mut self) {
        self.update_state = UpdateState::load(UpdateState::path(&self.paths.home));
    }

    fn snapshot_picker(&mut self, ui: &mut Ui, colors: &Palette) -> Option<i64> {
        let mut selected = self.snapshot.id;
        let refresh = ui
            .horizontal(|ui| {
                let height = ui.spacing().interact_size.y;
                let label = ui.add_sized(
                    [text_width(ui, "Snapshot", TextStyle::Body), height],
                    egui::Label::new("Snapshot"),
                );
                if let Ok(rows) = &self.snapshots {
                    let text = rows
                        .iter()
                        .find(|row| Some(row.id) == selected)
                        .map_or_else(|| "No snapshots".into(), Snapshot::label)
                        .replace(['\r', '\n'], " ");
                    let width = width_before(ui, button_width(ui, "Refresh"), 340.0);
                    let spacing = ui.spacing_mut();
                    spacing.icon_width = height - spacing.button_padding.y * 2.0;
                    let text_width = width
                        - spacing.button_padding.x * 2.0
                        - spacing.icon_width
                        - spacing.icon_spacing;
                    let text = WidgetText::from(text).into_galley(
                        ui,
                        Some(TextWrapMode::Truncate),
                        text_width.max(0.0),
                        TextStyle::Button,
                    );
                    let combo = egui::ComboBox::from_id_salt("snapshot")
                        .width(width)
                        .selected_text(text)
                        .truncate()
                        .show_ui(ui, |ui| {
                            ui.set_max_width(width);
                            for row in rows {
                                let entry = egui::Button::new(row.label())
                                    .selected(selected == Some(row.id))
                                    .truncate();
                                if ui.add(entry).on_hover_text(&row.root).clicked() {
                                    selected = Some(row.id);
                                }
                            }
                        });
                    combo.response.labelled_by(label.id);
                }
                ui.button("Refresh").clicked()
            })
            .inner;
        if refresh {
            self.snapshots = read_snapshots(&self.paths, &self.config);
            self.refresh_update_state();
            selected = selected
                .filter(|&id| snapshot_by_id(&self.snapshots, id).is_some())
                .or_else(|| latest(&self.snapshots));
        }
        if refresh || selected != self.snapshot.id {
            self.snapshot = SnapshotCache::new(selected);
        }
        ui.add_space(12.0);
        if let Err(error) = &self.snapshots {
            show_error(ui, colors, error);
        } else if selected.is_none() {
            ui.colored_label(colors.text_bright, "No completed snapshots");
            ui.colored_label(colors.muted, "Run an Arkos scan, then refresh this view.");
        }
        selected
    }

    fn treemap(&mut self, ui: &mut Ui, colors: &Palette, id: i64) {
        if let Some(snapshot) = snapshot_by_id(&self.snapshots, id) {
            let frame = Frame::NONE.fill(colors.bg_panel).inner_margin(12);
            frame.show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.strong(format_size(snapshot.bytes));
                    ui.label(format!("{} files", snapshot.files));
                    ui.label(format!("{} directories", snapshot.dirs));
                });
                ui.colored_label(colors.muted, SIZE_NOTE);
            });
            ui.add_space(12.0);
        }
        let previous = self.map_color;
        map_color_picker(ui, colors, &mut self.map_color);
        let time = ui.input(|input| input.time);
        let cache = &mut self.snapshot;
        if self.capture.is_none() && previous != self.map_color {
            cache.color_change = Some((previous, time));
        }
        let (previous, blend) = match cache.color_change {
            Some((previous, started)) if time - started < COLOR_TRANSITION => {
                ui.ctx().request_repaint();
                (
                    previous,
                    egui::emath::easing::cubic_in_out(((time - started) / COLOR_TRANSITION) as f32),
                )
            }
            _ => (self.map_color, 1.0),
        };
        let map = match cache.map.get_or_insert_with(|| {
            with_snapshot(&self.paths, &self.config, id, |conn| load_map(conn, id))
        }) {
            Ok(Some(map)) => map,
            Ok(None) => {
                ui.colored_label(colors.muted, "This snapshot has no data to map.");
                return;
            }
            Err(error) => return show_error(ui, colors, error),
        };
        let heat = if self.map_color.needs_heat() || previous.needs_heat() {
            match cache.heat.get_or_insert_with(|| {
                let mapped: Vec<_> = map.rows.iter().map(|r| (r.id, r.parent_id)).collect();
                with_snapshot(&self.paths, &self.config, id, |conn| {
                    heat_map(conn, id, &mapped)
                })
            }) {
                Ok(heat) => Some(&*heat),
                Err(error) => return show_error(ui, colors, error),
            }
        } else {
            None
        };
        let index = map.breadcrumbs(ui, &mut cache.zoom_dir_id);
        if map.truncated {
            ui.colored_label(
                colors.muted,
                format!("Showing the {MAP_DIR_LIMIT} largest directories."),
            );
        }
        ui.add_space(8.0);
        let (rect, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
        let style = MapStyle {
            colors,
            color: self.map_color,
            previous,
            blend,
            heat,
        };
        map.paint(ui, &style, rect, index, index, &mut cache.zoom_dir_id);
    }

    fn search(&mut self, ui: &mut Ui, colors: &Palette, id: i64) {
        let run = ui
            .horizontal_wrapped(|ui| {
                let margin = egui::Margin::symmetric(4, 2);
                let edit_width = ui.available_width()
                    - text_width(ui, "Query", TextStyle::Body)
                    - text_width(ui, "Extension", TextStyle::Body)
                    - button_width(ui, "Search")
                    - 4.0 * ui.spacing().item_spacing.x
                    - 2.0 * margin.sum().x;
                let extension_width = (edit_width * 0.22).clamp(24.0, 82.0);
                let query_width = (edit_width - extension_width).clamp(24.0, 360.0);
                let mut lost_focus = false;
                for (label, text, hint, width) in [
                    ("Query", &mut self.query, "Name, path, or glob", query_width),
                    ("Extension", &mut self.extension, "All", extension_width),
                ] {
                    ui.label(label);
                    lost_focus |= ui
                        .add(
                            egui::TextEdit::singleline(text)
                                .hint_text(hint)
                                .margin(margin)
                                .desired_width(width),
                        )
                        .lost_focus();
                }
                ui.button("Search").clicked()
                    || (lost_focus && ui.input(|input| input.key_pressed(Key::Enter)))
            })
            .inner;
        if run {
            let ext = self.extension.trim();
            let opts = SearchOptions {
                pattern: self.query.clone(),
                dirs: false,
                ext: (!ext.is_empty()).then(|| ext.to_owned()),
                min_size: 0,
                max_size: None,
                limit: SEARCH_LIMIT,
            };
            self.snapshot.hits = Some(with_snapshot(&self.paths, &self.config, id, |conn| {
                search_snapshot(conn, id, &opts)
            }));
        }
        ui.add_space(8.0);
        match &self.snapshot.hits {
            Some(Ok(hits)) if hits.is_empty() => {
                ui.colored_label(colors.muted, "No matching files.");
            }
            Some(Ok(hits)) => {
                if hits.len() == SEARCH_LIMIT {
                    ui.colored_label(
                        colors.muted,
                        format!("Showing the {SEARCH_LIMIT} largest matches."),
                    );
                }
                egui::ScrollArea::vertical().show(ui, |ui| {
                    let width = 92.0;
                    let path_width = remaining_width(ui, width, width);
                    grid(ui, "search-results", |ui| {
                        for (width, label) in
                            [(width, "Size"), (width, "Extension"), (path_width, "Path")]
                        {
                            cell(ui, width, egui::RichText::new(label).strong());
                        }
                        ui.end_row();
                        for hit in hits {
                            let ext = hit.ext.as_deref().unwrap_or("(none)");
                            cell(ui, width, format_size(hit.bytes));
                            cell(ui, width, ext).on_hover_text(ext);
                            cell(ui, path_width, &hit.path).on_hover_text(&hit.path);
                            ui.end_row();
                        }
                    });
                });
            }
            Some(Err(error)) => show_error(ui, colors, error),
            None => {}
        }
    }

    fn stats(&mut self, ui: &mut Ui, colors: &Palette, id: i64) {
        let config = &self.config;
        let stats = self.snapshot.stats.get_or_insert_with(|| {
            let alerts = AlertOptions {
                min_bytes: config.alert_min_bytes,
                min_percent: config.alert_min_percent,
                limit: 10,
            };
            with_snapshot(&self.paths, config, id, |conn| {
                let stats = query_stats(conn, id, 15)?;
                let growth = previous_of(conn, id)?
                    .map(|prev| growth_alerts(conn, prev, id, alerts))
                    .transpose()?;
                Ok((stats, growth))
            })
        });
        let (stats, growth) = match stats {
            Ok(pair) => pair,
            Err(error) => return show_error(ui, colors, error),
        };
        egui::ScrollArea::vertical().show(ui, |ui| {
            if let Some(growth) = growth {
                ui.heading(format!("Growth since #{}", growth.snapshot_a));
                ui.colored_label(
                    colors.muted,
                    format!(
                        "Folders that grew by at least {} and {}% (alert_min_bytes and alert_min_percent in arkos.toml).",
                        format_size(growth.min_bytes),
                        growth.min_percent
                    ),
                );
                if growth.alerts.is_empty() {
                    ui.label("No folder grew past the thresholds.");
                }
                let (delta_width, percent_width) = (92.0, 70.0);
                let path_width = remaining_width(ui, delta_width, percent_width);
                grid(ui, "growth-alerts", |ui| {
                    for alert in &growth.alerts {
                        let delta = egui::RichText::new(format_delta(alert.delta_bytes)).color(colors.gold);
                        let percent = alert.percent.map_or_else(|| "new".into(), |p| format!("+{p:.0}%"));
                        cell(ui, delta_width, delta);
                        cell(ui, percent_width, percent);
                        ui.add_sized([path_width, 0.0], egui::Label::new(&alert.path).truncate())
                            .on_hover_text(&alert.path);
                        ui.end_row();
                    }
                });
                if growth.more > 0 {
                    ui.colored_label(
                        colors.muted,
                        format!(
                            "{} more: arkos alerts --from {} --to {} --limit 200",
                            growth.more, growth.snapshot_a, growth.snapshot_b
                        ),
                    );
                }
                ui.add_space(16.0);
            }
            ui.heading("Extension share");
            if stats.extensions.is_empty() {
                ui.colored_label(colors.muted, "This snapshot contains no files.");
            }
            for ext in &stats.extensions {
                ui.horizontal(|ui| {
                    let share = format!("{:.1}% · {}", ext.share_pct, format_size(ext.bytes));
                    ui.add_sized([92.0, 18.0], egui::Label::new(&ext.ext).truncate())
                        .on_hover_text(&ext.ext);
                    let width = width_before(ui, text_width(ui, &share, TextStyle::Body), 360.0);
                    share_bar(ui, colors, width, (ext.share_pct / 100.0) as f32);
                    ui.label(share);
                });
            }
            ui.add_space(16.0);
            ui.heading("File age");
            grid(ui, "age-buckets", |ui| {
                for label in ["Age", "Files", "Size"] {
                    ui.strong(label);
                }
                ui.end_row();
                for bucket in &stats.age_buckets {
                    ui.label(&bucket.label);
                    ui.label(bucket.files.to_string());
                    ui.label(format_size(bucket.bytes));
                    ui.end_row();
                }
            });
        });
    }

    fn settings(&mut self, ui: &mut Ui, colors: &Palette) {
        ui.heading("Theme");
        if let Some(theme) = choose(
            ui,
            self.theme,
            [(PanelTheme::Dark, "Dark"), (PanelTheme::Light, "Light")],
        ) {
            self.preference_error = Config::set_panel_theme(&self.paths.config, theme).err();
            if self.preference_error.is_none() {
                self.theme = theme;
                theme::apply(ui.ctx(), theme);
                ui.ctx().request_repaint();
            }
        }
        ui.add_space(12.0);
        ui.heading("Window size");
        if let Some(preset) = choose(
            ui,
            self.preset,
            [
                (WindowPreset::Compact, "Compact"),
                (WindowPreset::Standard, "Standard"),
                (WindowPreset::Wide, "Wide"),
                (WindowPreset::Maximized, "Maximized"),
            ],
        ) {
            self.preference_error = Config::set_window_preset(&self.paths.config, preset).err();
            if self.preference_error.is_none() {
                self.preset = preset;
                self.nav.set_preset(
                    ui.ctx(),
                    preset.starts_maximized(),
                    size(preset.dimensions()),
                );
            }
        }
        if let Some(error) = &self.preference_error {
            show_error(ui, colors, error);
        }

        ui.add_space(16.0);
        ui.horizontal(|ui| {
            ui.heading("Updates");
            if ui.button("Refresh").clicked() {
                self.refresh_update_state();
            }
        });
        let version = env!("CARGO_PKG_VERSION");
        ui.label(format!(
            "Arkos {version} · {} checks",
            self.config.update_check
        ));
        match &self.update_state {
            Ok(state) => {
                let available = SemVer::parse(version)
                    .ok()
                    .and_then(|current| available_update(&current, state));
                if let Some(update) = available {
                    ui.label(format!("Version {} is available.", update.version));
                } else if state.last_checked_epoch.is_some() {
                    ui.label("The last check found no eligible update.");
                } else {
                    ui.colored_label(colors.muted, "No update check has completed.");
                }
                if let Some(error) = &state.last_error {
                    ui.colored_label(colors.text_bright, error);
                }
            }
            Err(error) => show_error(ui, colors, error),
        }
    }
}

fn width_before(ui: &Ui, trailing: f32, max: f32) -> f32 {
    (ui.available_width() - trailing - ui.spacing().item_spacing.x).clamp(0.0, max)
}

fn remaining_width(ui: &Ui, first: f32, second: f32) -> f32 {
    (ui.available_width() - first - second - 2.0 * ui.spacing().item_spacing.x).max(0.0)
}

fn cell(ui: &mut Ui, width: f32, text: impl Into<WidgetText>) -> egui::Response {
    ui.add_sized([width, 0.0], egui::Label::new(text).truncate())
}

fn grid(ui: &mut Ui, id: &str, draw: impl FnOnce(&mut Ui)) {
    egui::Grid::new(id)
        .striped(true)
        .min_col_width(0.0)
        .show(ui, draw);
}

fn share_bar(ui: &mut Ui, colors: &Palette, width: f32, share: f32) {
    let (track, _) = ui.allocate_exact_size(vec2(width, 18.0), Sense::hover());
    let painter = ui.painter();
    painter.rect(
        track,
        2,
        colors.bg_input,
        Stroke::new(1.0_f32, colors.line_subtle),
        StrokeKind::Inside,
    );
    let inner = track.shrink(1.0);
    let fill_w = inner.width() * share.clamp(0.0, 1.0);
    if fill_w >= 1.0 {
        let fill = Rect::from_min_size(inner.min, vec2(fill_w, inner.height()));
        painter.rect_filled(fill, 2, colors.gold_dim);
    }
}

fn choose<T: Copy + Eq>(
    ui: &mut Ui,
    current: T,
    choices: impl IntoIterator<Item = (T, &'static str)>,
) -> Option<T> {
    ui.horizontal_wrapped(|ui| {
        let mut selected = None;
        for (value, label) in choices {
            if ui.selectable_label(current == value, label).clicked() {
                selected = Some(value);
            }
        }
        selected
    })
    .inner
}

fn map_color_picker(ui: &mut Ui, colors: &Palette, color: &mut MapColor) {
    ui.horizontal_wrapped(|ui| {
        ui.label("Colour");
        egui::ComboBox::from_id_salt("map-color")
            .selected_text(color.label())
            .show_ui(ui, |ui| {
                for choice in [MapColor::Depth, MapColor::Age]
                    .into_iter()
                    .chain(TypeGroup::ALL.map(MapColor::Type))
                {
                    let label = match choice {
                        MapColor::Type(group) => format!("Type: {}", group.label()),
                        other => other.label().to_owned(),
                    };
                    ui.selectable_value(color, choice, label);
                }
            });
        let description = match *color {
            MapColor::Depth => "Shades alternate by folder depth.".to_owned(),
            MapColor::Age => {
                heat_legend(ui, colors, "3 years or older", "changed today");
                "Byte-weighted age of the files.".to_owned()
            }
            MapColor::Type(group) => {
                heat_legend(ui, colors, "none", "all");
                format!("Share of each tile's bytes in {}.", group.label())
            }
        };
        ui.colored_label(colors.muted, description);
    });
}

fn text_width(ui: &Ui, text: &str, style: TextStyle) -> f32 {
    WidgetText::from(text)
        .into_galley(ui, Some(TextWrapMode::Extend), f32::INFINITY, style)
        .size()
        .x
}

fn button_width(ui: &Ui, text: &str) -> f32 {
    text_width(ui, text, TextStyle::Button) + 2.0 * ui.spacing().button_padding.x
}

fn show_error(ui: &mut Ui, colors: &Palette, error: &Error) {
    let frame = Frame::NONE
        .stroke(Stroke::new(1.0_f32, colors.lining))
        .inner_margin(8);
    frame.show(ui, |ui| {
        ui.colored_label(colors.text_bright, error.to_string())
    });
}

#[derive(Default)]
struct SnapshotCache {
    id: Option<i64>,
    map: Option<Result<Option<MapData>>>,
    heat: Option<Result<HeatMap>>,
    stats: Option<Result<(SnapshotStats, Option<AlertReport>)>>,
    hits: Option<Result<Vec<SearchHit>>>,
    zoom_dir_id: Option<i64>,
    color_change: Option<(MapColor, f64)>,
}

impl SnapshotCache {
    fn new(id: Option<i64>) -> Self {
        Self {
            id,
            ..Self::default()
        }
    }
}

fn missing_snapshot(id: i64) -> Error {
    Error::Input(format!("completed snapshot {id} not found"))
}

fn snapshot_by_id(snapshots: &Result<Vec<Snapshot>>, id: i64) -> Option<&Snapshot> {
    snapshots.as_ref().ok()?.iter().find(|row| row.id == id)
}

fn latest(snapshots: &Result<Vec<Snapshot>>) -> Option<i64> {
    snapshots.as_ref().ok()?.first().map(|row| row.id)
}

struct Snapshot {
    id: i64,
    root: String,
    label: Option<String>,
    bytes: i64,
    files: i64,
    dirs: i64,
}

impl Snapshot {
    fn label(&self) -> String {
        format!(
            "#{} · {}",
            self.id,
            self.label.as_deref().unwrap_or(&self.root)
        )
    }
}

fn with_snapshot<T>(
    paths: &Paths,
    config: &Config,
    id: i64,
    read: impl FnOnce(&Connection) -> Result<T>,
) -> Result<T> {
    let conn = open_read(&paths.db, config.busy_timeout_ms)?.ok_or_else(|| missing_snapshot(id))?;
    read_tx(&conn, || read(&conn))
}

fn rows<T>(
    conn: &Connection,
    sql: &str,
    params: impl Params,
    map: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    conn.prepare(sql)
        .map_err(map_db_err)?
        .query_map(params, map)
        .map_err(map_db_err)?
        .collect::<rusqlite::Result<_>>()
        .map_err(map_db_err)
}

fn read_snapshots(paths: &Paths, config: &Config) -> Result<Vec<Snapshot>> {
    let Some(conn) = open_read(&paths.db, config.busy_timeout_ms)? else {
        return Ok(Vec::new());
    };
    read_tx(&conn, || {
        rows(
            &conn,
            "SELECT id, root, label, bytes, files, dirs FROM arkos_snapshots
         WHERE state = 'complete' ORDER BY started_at DESC, id DESC",
            [],
            |row| {
                Ok(Snapshot {
                    id: row.get(0)?,
                    root: row.get(1)?,
                    label: row.get(2)?,
                    bytes: row.get(3)?,
                    files: row.get(4)?,
                    dirs: row.get(5)?,
                })
            },
        )
    })
}

struct MapData {
    rows: Vec<DirRow>,
    children: HashMap<i64, Vec<usize>>,
    root: usize,
    truncated: bool,
}

fn load_map(conn: &Connection, id: i64) -> Result<Option<MapData>> {
    require_complete_snapshot(conn, id)?;
    let mut rows = rows(
        conn,
        MAP_QUERY,
        params![id, MAP_DEPTH, MAP_DIR_LIMIT + 1],
        |row| {
            Ok(DirRow {
                id: row.get(0)?,
                parent_id: row.get(1)?,
                path: row.get(2)?,
                name: row.get(3)?,
                depth: row.get(4)?,
                bytes: row.get(5)?,
            })
        },
    )?;
    let truncated = rows.len() > MAP_DIR_LIMIT;
    rows.truncate(MAP_DIR_LIMIT);
    let Some(root) = rows.iter().position(|row| row.depth == 0) else {
        return Ok(None);
    };
    let mut children = HashMap::<i64, Vec<usize>>::new();
    for (index, row) in rows.iter().enumerate() {
        if let Some(parent) = row.parent_id {
            children.entry(parent).or_default().push(index);
        }
    }
    Ok(Some(MapData {
        rows,
        children,
        root,
        truncated,
    }))
}

struct MapStyle<'a> {
    colors: &'a Palette,
    color: MapColor,
    previous: MapColor,
    blend: f32,
    heat: Option<&'a HeatMap>,
}

impl MapStyle<'_> {
    fn fill(&self, base: Color32, tile: Option<&TileHeat>) -> (Color32, String) {
        let Some(tile) = tile else {
            return (base, String::new());
        };
        let note = match self.color {
            MapColor::Depth => String::new(),
            MapColor::Age => tile
                .mean_age_days()
                .map(|days| format!(" · mean age {}", format_age(days)))
                .unwrap_or_default(),
            MapColor::Type(group) => {
                format!(" · {} {:.0}%", group.label(), tile.share(group) * 100.0)
            }
        };
        let current = self.color.heat(tile).unwrap_or_default();
        let previous = self.previous.heat(tile).unwrap_or_default();
        let heat = egui::lerp(previous..=current, f64::from(self.blend));
        (heat_fill(base, self.colors.gold, heat), note)
    }
}

fn heat_fill(base: Color32, gold: Color32, heat: f64) -> Color32 {
    base.lerp_to_gamma(gold, (heat.clamp(0.0, 1.0) * 0.85) as f32)
}

fn luminance(color: Color32) -> f32 {
    let channel = |c: u8| f32::from(c) / 255.0;
    0.2126 * channel(color.r()) + 0.7152 * channel(color.g()) + 0.0722 * channel(color.b())
}

/// Whichever of the text colour and the deepest background reads better on `fill`.
fn label_color(colors: &Palette, fill: Color32) -> Color32 {
    let on = luminance(fill);
    if (luminance(colors.text) - on).abs() >= (luminance(colors.bg_deepest) - on).abs() {
        colors.text
    } else {
        colors.bg_deepest
    }
}

fn format_age(days: f64) -> String {
    if days < 1.0 {
        "under a day".to_owned()
    } else if days < 60.0 {
        format!("{days:.0} days")
    } else if days < 730.0 {
        format!("{:.0} months", days / 30.44)
    } else {
        format!("{:.1} years", days / 365.25)
    }
}

fn heat_legend(ui: &mut Ui, colors: &Palette, low: &str, high: &str) {
    ui.colored_label(colors.muted, low);
    let (rect, _) = ui.allocate_exact_size(vec2(120.0, 14.0), Sense::hover());
    let steps = 6;
    let width = rect.width() / steps as f32;
    for step in 0..steps {
        let heat = step as f64 / (steps - 1) as f64;
        let swatch = Rect::from_min_size(
            rect.min + vec2(width * step as f32, 0.0),
            vec2(width, rect.height()),
        );
        ui.painter()
            .rect_filled(swatch, 0, heat_fill(colors.bg_panel, colors.gold, heat));
    }
    ui.painter().rect_stroke(
        rect,
        0,
        Stroke::new(1.0_f32, colors.line),
        StrokeKind::Inside,
    );
    ui.colored_label(colors.muted, high);
}

impl MapData {
    fn breadcrumbs(&self, ui: &mut Ui, zoom: &mut Option<i64>) -> usize {
        let find = |id| self.rows.iter().position(|row| row.id == id);
        let index = zoom.and_then(find).unwrap_or(self.root);
        let parents = |&i: &usize| self.rows[i].parent_id.and_then(find);
        let crumbs: Vec<_> = std::iter::successors(Some(index), parents)
            .take((MAP_DEPTH + 1) as usize)
            .collect();
        let mut next = index;
        ui.horizontal_wrapped(|ui| {
            for crumb in crumbs.into_iter().rev() {
                let dir = &self.rows[crumb];
                let name = if crumb == self.root {
                    "Root"
                } else {
                    ui.label("/");
                    &dir.name
                };
                let button = egui::Button::new(name).small().truncate();
                if ui.add(button).on_hover_text(&dir.path).clicked() {
                    next = crumb;
                }
            }
        });
        *zoom = (next != self.root).then_some(self.rows[next].id);
        next
    }

    fn paint(
        &self,
        ui: &Ui,
        style: &MapStyle,
        area: Rect,
        index: usize,
        root: usize,
        zoom: &mut Option<i64>,
    ) {
        let colors = style.colors;
        if area.width() < 4.0 || area.height() < 4.0 {
            return;
        }
        let dir = &self.rows[index];
        let children = self.children.get(&dir.id).map_or(&[][..], Vec::as_slice);
        let inner = if index == root {
            area
        } else {
            let base = if dir.depth % 2 == 0 {
                colors.bg_panel
            } else {
                colors.bg_panel_2
            };
            let (fill, note) = style.fill(
                base,
                style.heat.and_then(|heat| heat.cumulative.get(&dir.id)),
            );
            let border = if dir.depth == 1 {
                colors.gold_dim
            } else {
                colors.line
            };
            let tooltip = format!("{} · {}{note}", dir.path, format_size(dir.bytes));
            paint_tile(ui, colors, area, fill, border, &dir.name);
            let tile = ui
                .interact(area, ui.id().with(dir.id), Sense::click())
                .on_hover_text(tooltip)
                .on_hover_cursor(CursorIcon::PointingHand);
            tile.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &dir.name)
            });
            if tile.clicked() {
                *zoom = Some(dir.id);
                ui.ctx().request_repaint();
            }
            Rect::from_min_max(area.min + vec2(2.0, 20.0), area.max - vec2(2.0, 2.0))
        };
        if (children.is_empty() && index != root) || inner.width() < 4.0 || inner.height() < 4.0 {
            return;
        }

        let mut tiles: Vec<_> = children
            .iter()
            .map(|&child| (self.rows[child].bytes, Some(child)))
            .collect();
        let remaining = dir.bytes - tiles.iter().map(|(bytes, _)| bytes).sum::<i64>();
        if remaining > 0 {
            let at = tiles.partition_point(|(bytes, _)| *bytes >= remaining);
            tiles.insert(at, (remaining, None));
        }
        let (w, h) = (f64::from(inner.width()), f64::from(inner.height()));
        let scale = w * h / dir.bytes as f64;
        let areas: Vec<_> = tiles
            .iter()
            .map(|(bytes, _)| *bytes as f64 * scale)
            .collect();
        let rectangles = treemap::squarify(
            &areas,
            treemap::Rect {
                x: 0.0,
                y: 0.0,
                w,
                h,
            },
        );
        for ((bytes, child), tile) in tiles.into_iter().zip(rectangles) {
            let rect = Rect::from_min_size(
                inner.min + vec2(tile.x as f32, tile.y as f32),
                vec2(tile.w as f32, tile.h as f32),
            )
            .intersect(inner)
            .shrink(1.0);
            if let Some(child) = child {
                self.paint(ui, style, rect, child, root, zoom);
            } else if rect.width() >= 4.0 && rect.height() >= 4.0 {
                let label = if self.truncated {
                    "Other files and folders"
                } else {
                    "Files here"
                };
                let (fill, note) = style.fill(
                    colors.bg_input,
                    style.heat.and_then(|heat| heat.own.get(&dir.id)),
                );
                paint_tile(ui, colors, rect, fill, colors.gold_dim, label);
                ui.interact(rect, ui.id().with((dir.id, "files")), Sense::hover())
                    .on_hover_text(format!(
                        "{} · {label} · {}{note}",
                        dir.path,
                        format_size(bytes)
                    ));
            }
        }
    }
}

fn paint_tile(
    ui: &Ui,
    colors: &Palette,
    rect: Rect,
    fill: egui::Color32,
    border: egui::Color32,
    label: &str,
) {
    let painter = ui.painter().with_clip_rect(rect.shrink(1.0));
    ui.painter().rect(
        rect,
        0,
        fill,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    if rect.width() >= 32.0 && rect.height() >= 19.0 {
        painter.text(
            rect.min + vec2(5.0, 3.0),
            Align2::LEFT_TOP,
            label,
            FontId::proportional(12.0),
            label_color(colors, fill),
        );
    }
}

fn resize_edges(ctx: &egui::Context, navbar: &NavbarLayout, state: &NavbarState) {
    if !state.can_move_or_resize()
        || ctx.is_using_pointer()
        || ctx.dragged_id().is_some()
        || egui::Popup::is_any_open(ctx)
    {
        return;
    }
    let (pointer, pressed) = ctx.input(|input| {
        (
            input.pointer.latest_pos(),
            input.pointer.button_pressed(PointerButton::Primary),
        )
    });
    let Some(pos) = pointer else { return };
    let screen = ctx.viewport_rect();
    if !screen.contains(pos)
        || navbar
            .tab_rects
            .iter()
            .chain(&navbar.control_rects)
            .any(|r| r.contains(pos))
    {
        return;
    }
    let left = pos.x < screen.left() + navbar::RESIZE_MARGIN;
    let right = pos.x > screen.right() - navbar::RESIZE_MARGIN;
    let top = pos.y < screen.top() + navbar::RESIZE_MARGIN;
    let bottom = pos.y > screen.bottom() - navbar::RESIZE_MARGIN;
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
    if pressed {
        ctx.send_viewport_cmd(ViewportCommand::BeginResize(direction));
    }
}

struct Capture {
    path: PathBuf,
    last_rect: Option<Rect>,
    settled_frames: u8,
    requested_at: Option<Instant>,
    result: Rc<RefCell<Option<Result<()>>>>,
}

impl Capture {
    fn new(path: PathBuf) -> Result<Self> {
        let parent = parent_dir(&path);
        match fs::symlink_metadata(&path) {
            Ok(_) => return Err(screenshot_exists(&path)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(source) => return Err(screenshot_io("check panel screenshot path", source)),
        }
        if path.file_name().is_none() || !parent.is_dir() {
            return Err(Error::Input(format!(
                "choose a screenshot filename in an existing directory: {}",
                path.display()
            )));
        }
        Ok(Self {
            path,
            last_rect: None,
            settled_frames: 0,
            requested_at: None,
            result: Rc::new(RefCell::new(None)),
        })
    }

    fn update(&mut self, ctx: &egui::Context) {
        if ctx.output(|output| output.num_completed_passes != 0) || self.result.borrow().is_some() {
            return;
        }
        if let Some(requested_at) = self.requested_at {
            let image = ctx.input(|input| {
                input.events.iter().find_map(|event| match event {
                    egui::Event::Screenshot {
                        viewport_id, image, ..
                    } if *viewport_id == egui::ViewportId::ROOT => Some(image.clone()),
                    _ => None,
                })
            });
            let result = image
                .map(|image| save_screenshot(&self.path, &image))
                .or_else(|| {
                    (requested_at.elapsed() >= SCREENSHOT_TIMEOUT).then(|| {
                        let error = io::Error::new(
                            io::ErrorKind::TimedOut,
                            "the renderer did not return a screenshot",
                        );
                        Err(screenshot_io("capture panel screenshot", error))
                    })
                });
            if let Some(result) = result {
                self.result.replace(Some(result));
                ctx.send_viewport_cmd(ViewportCommand::Close);
            } else {
                ctx.request_repaint_after(Duration::from_millis(16));
            }
            return;
        }
        let rect = ctx.viewport_rect();
        if self.last_rect != Some(rect) {
            self.settled_frames = 0;
        }
        self.last_rect = Some(rect);
        if self.settled_frames == 2 {
            // Glow reads the full RGBA framebuffer after compositing this frame.
            ctx.send_viewport_cmd(ViewportCommand::Screenshot(egui::UserData::default()));
            self.requested_at = Some(Instant::now());
        } else {
            self.settled_frames += 1;
        }
        ctx.request_repaint();
    }
}

fn screenshot_exists(path: &Path) -> Error {
    Error::Refused(format!(
        "screenshot output already exists: {}",
        path.display()
    ))
}

fn screenshot_io(context: &'static str, source: io::Error) -> Error {
    Error::Io { context, source }
}

fn save_screenshot(path: &Path, image: &egui::ColorImage) -> Result<()> {
    let save = || -> io::Result<()> {
        let mut temporary = tempfile::Builder::new()
            .prefix(".arkos-screenshot-")
            .tempfile_in(parent_dir(path))?;
        let [width, height] = image.size;
        let width = u32::try_from(width).map_err(io::Error::other)?;
        let height = u32::try_from(height).map_err(io::Error::other)?;
        let rgba = image
            .pixels
            .iter()
            .flat_map(|pixel| pixel.to_array())
            .collect();
        let icon = egui::IconData {
            width,
            height,
            rgba,
        };
        let png = icon.to_png_bytes().map_err(io::Error::other)?;
        temporary.write_all(&png)?;
        temporary.flush()?;
        temporary.as_file().sync_all()?;
        temporary.persist_noclobber(path)?;
        Ok(())
    };
    save().map_err(|source| {
        if source.kind() == io::ErrorKind::AlreadyExists {
            screenshot_exists(path)
        } else {
            screenshot_io("save panel screenshot", source)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_repaints_and_closes_on_timeout(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let mut capture = Capture::new(dir.path().join("panel.png"))?;
        let ctx = egui::Context::default();
        let mut frame = || ctx.run(egui::RawInput::default(), |ctx| capture.update(ctx));
        let root = egui::ViewportId::ROOT;
        assert!(frame().viewport_output[&root].commands.is_empty());
        assert!(frame().viewport_output[&root].commands.is_empty());
        assert!(matches!(
            frame().viewport_output[&root].commands.as_slice(),
            [ViewportCommand::Screenshot(_)]
        ));
        let waiting = &frame().viewport_output[&root];
        assert!(waiting.commands.is_empty());
        assert!(waiting.repaint_delay <= Duration::from_millis(16));

        capture.requested_at = Some(Instant::now() - SCREENSHOT_TIMEOUT);
        let output = ctx.run(egui::RawInput::default(), |ctx| capture.update(ctx));
        assert_eq!(
            output.viewport_output[&root].commands,
            [ViewportCommand::Close]
        );
        assert!(matches!(
            capture.result.take(),
            Some(Err(Error::Io { source, .. })) if source.kind() == io::ErrorKind::TimedOut
        ));
        assert!(!capture.path.exists());
        Ok(())
    }

    #[test]
    fn screenshot_writes_a_png_and_preserves_a_concurrent_output(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let output = dir.path().join("panel.png");
        let capture = Capture::new(output.clone())?;
        let image = egui::ColorImage::filled([2, 2], egui::Color32::WHITE);
        fs::write(&output, b"existing")?;
        assert!(matches!(
            save_screenshot(&capture.path, &image),
            Err(Error::Refused(_))
        ));
        assert_eq!(fs::read(&output)?, b"existing");
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);

        fs::remove_file(&output)?;
        save_screenshot(&capture.path, &image)?;
        assert!(fs::read(output)?.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }
}
