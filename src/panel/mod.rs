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
use crate::paths::Paths;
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
use navbar::{NavbarLayout, NavbarState, Tab};
use rusqlite::{params, Connection};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};
use theme::Palette;

const TITLE: &str = "Arkos";
const MAP_DEPTH: i32 = 4;
const MAP_DIR_LIMIT: usize = 2048;
/// The treemap's folders: the largest first, at most `?3`, never a file row. Parameters are the
/// snapshot id, the deepest level shown and the row limit.
pub const MAP_QUERY: &str = "SELECT id, parent_id, path, name, depth, bytes FROM arkos_dirs
     WHERE snapshot_id = ?1 AND depth <= ?2 AND bytes > 0
     ORDER BY bytes DESC, depth ASC, id ASC LIMIT ?3";
const SEARCH_LIMIT: usize = 200;
const SCREENSHOT_TIMEOUT: Duration = Duration::from_secs(10);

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

    if let Some(capture_result) = capture_result {
        capture_result.take().unwrap_or_else(|| {
            Err(Error::Input(
                "the panel closed before the screenshot was captured".into(),
            ))
        })
    } else {
        Ok(())
    }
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
    selected: Option<i64>,
    map: Option<Result<Option<MapData>>>,
    map_color: MapColor,
    /// Heat for the current map; loaded the first time a heat colour is picked.
    heat: Option<Result<HeatMap>>,
    stats: Option<Result<(SnapshotStats, Option<AlertReport>)>>,
    search: Search,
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
        let snapshots = read_snapshots(&paths, &config);
        let (snapshots, selected) = if let Some(id) = options.snapshot {
            let rows = snapshots?;
            if !rows.iter().any(|snapshot| snapshot.id == id) {
                return Err(Error::Input(format!("completed snapshot {id} not found")));
            }
            (Ok(rows), Some(id))
        } else {
            let selected = snapshots
                .as_ref()
                .ok()
                .and_then(|rows| rows.first().map(|s| s.id));
            (snapshots, selected)
        };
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
            selected,
            map: None,
            map_color: options.map_color,
            heat: None,
            stats: None,
            search: Search::default(),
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
        if previous_tab != tab && tab == Tab::Settings {
            self.refresh_update_state();
        }
        let content = egui::CentralPanel::default()
            .frame(Frame::NONE.fill(colors.bg_ground).inner_margin(16))
            .show(ctx, |ui| {
                let selected = if tab == Tab::Settings {
                    None
                } else {
                    self.snapshot_picker(ui, colors)
                };
                match (tab, selected) {
                    (Tab::Settings, _) => self.settings(ui, colors),
                    (Tab::Treemap, Some(id)) => self.treemap(ui, colors, id),
                    (Tab::Search, Some(id)) => self.search(ui, colors, id),
                    (Tab::Stats, Some(id)) => self.stats(ui, colors, id),
                    (_, None) => {}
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
        let mut selected = self.selected;
        let refresh = ui
            .horizontal(|ui| {
                ui.label("Snapshot");
                if let Ok(rows) = &self.snapshots {
                    let label = selected
                        .and_then(|id| rows.iter().find(|row| row.id == id))
                        .map_or_else(|| "No snapshots".to_owned(), Snapshot::label);
                    let spacing = ui.spacing();
                    let width = (ui.available_width()
                        - button_width(ui, "Refresh")
                        - spacing.item_spacing.x)
                        .clamp(0.0, 340.0);
                    ui.allocate_ui(vec2(width, 0.0), |ui| {
                        egui::ComboBox::from_id_salt("snapshot")
                            .width(width)
                            .selected_text(label)
                            .truncate()
                            .show_ui(ui, |ui| {
                                ui.set_max_width(width);
                                for row in rows {
                                    let response = ui.add(
                                        egui::Button::new(row.label())
                                            .selected(selected == Some(row.id))
                                            .truncate(),
                                    );
                                    if response.on_hover_text(&row.root).clicked() {
                                        selected = Some(row.id);
                                    }
                                }
                            });
                    });
                }
                ui.button("Refresh").clicked()
            })
            .inner;
        if refresh {
            self.snapshots = read_snapshots(&self.paths, &self.config);
            self.refresh_update_state();
            selected = self.snapshots.as_ref().ok().and_then(|rows| {
                selected
                    .filter(|id| rows.iter().any(|row| row.id == *id))
                    .or_else(|| rows.first().map(|row| row.id))
            });
        }
        if refresh || selected != self.selected {
            self.selected = selected;
            self.map = None;
            self.heat = None;
            self.stats = None;
            self.search.hits = None;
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
        let Ok(snapshots) = &self.snapshots else {
            return;
        };
        if let Some(snapshot) = snapshots.iter().find(|row| row.id == id) {
            Frame::NONE
                .fill(colors.bg_panel)
                .inner_margin(12)
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(format_size(snapshot.bytes));
                        ui.label(format!("{} files", snapshot.files));
                        ui.label(format!("{} directories", snapshot.dirs));
                    });
                    ui.colored_label(colors.muted, SIZE_NOTE);
                });
            ui.add_space(12.0);
        }

        self.map_color_picker(ui, colors);
        ui.add_space(8.0);

        let result = self.map.get_or_insert_with(|| {
            with_snapshot(&self.paths, &self.config, id, |conn| load_map(conn, id))
        });
        match result {
            Ok(Some(map)) => {
                let color = self.map_color;
                let heat = if color.needs_heat() {
                    let heat = self.heat.get_or_insert_with(|| {
                        let mapped: Vec<_> =
                            map.rows.iter().map(|row| (row.id, row.parent_id)).collect();
                        with_snapshot(&self.paths, &self.config, id, |conn| {
                            heat_map(conn, id, &mapped)
                        })
                    });
                    match heat {
                        Ok(heat) => Some(&*heat),
                        Err(error) => {
                            show_error(ui, colors, error);
                            return;
                        }
                    }
                } else {
                    None
                };
                let style = MapStyle { color, heat };
                let (rect, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
                map.paint(ui, colors, &style, rect, map.root);
            }
            Ok(None) => {
                ui.colored_label(colors.muted, "This snapshot has no data to map.");
            }
            Err(error) => show_error(ui, colors, error),
        }
    }

    fn map_color_picker(&mut self, ui: &mut Ui, colors: &Palette) {
        ui.horizontal_wrapped(|ui| {
            ui.label("Colour");
            let current = self.map_color;
            egui::ComboBox::from_id_salt("map-color")
                .selected_text(current.label())
                .show_ui(ui, |ui| {
                    let choices = [MapColor::Depth, MapColor::Age]
                        .into_iter()
                        .chain(TypeGroup::ALL.into_iter().map(MapColor::Type));
                    for choice in choices {
                        let label = match choice {
                            MapColor::Type(group) => format!("Type: {}", group.label()),
                            other => other.label().to_owned(),
                        };
                        ui.selectable_value(&mut self.map_color, choice, label);
                    }
                });
            match self.map_color {
                MapColor::Depth => {
                    ui.colored_label(colors.muted, "Shades alternate by folder depth.");
                }
                MapColor::Age => {
                    heat_legend(ui, colors, "3 years or older", "changed today");
                    ui.colored_label(colors.muted, "Byte-weighted age of the files.");
                }
                MapColor::Type(group) => {
                    heat_legend(ui, colors, "none", "all");
                    ui.colored_label(
                        colors.muted,
                        format!("Share of each tile's bytes in {}.", group.label()),
                    );
                }
            }
        });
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
                ui.label("Query");
                let query = ui.add(
                    egui::TextEdit::singleline(&mut self.search.query)
                        .hint_text("Name, path, or glob")
                        .margin(margin)
                        .desired_width(query_width),
                );
                ui.label("Extension");
                let ext = ui.add(
                    egui::TextEdit::singleline(&mut self.search.extension)
                        .hint_text("All")
                        .margin(margin)
                        .desired_width(extension_width),
                );
                ui.button("Search").clicked()
                    || ((query.lost_focus() || ext.lost_focus())
                        && ui.input(|input| input.key_pressed(Key::Enter)))
            })
            .inner;
        if run {
            let ext = self.search.extension.trim();
            let opts = SearchOptions {
                pattern: self.search.query.clone(),
                dirs: false,
                ext: (!ext.is_empty()).then(|| ext.to_owned()),
                min_size: 0,
                max_size: None,
                limit: SEARCH_LIMIT,
            };
            self.search.hits = Some(with_snapshot(&self.paths, &self.config, id, |conn| {
                search_snapshot(conn, id, &opts)
            }));
        }
        ui.add_space(8.0);
        match &self.search.hits {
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
                    let size_width = 92.0;
                    let extension_width = 92.0;
                    let path_width = (ui.available_width()
                        - size_width
                        - extension_width
                        - 2.0 * ui.spacing().item_spacing.x)
                        .max(0.0);
                    egui::Grid::new("search-results")
                        .striped(true)
                        .min_col_width(0.0)
                        .show(ui, |ui| {
                            for (width, label) in [
                                (size_width, "Size"),
                                (extension_width, "Extension"),
                                (path_width, "Path"),
                            ] {
                                ui.add_sized(
                                    [width, 0.0],
                                    egui::Label::new(egui::RichText::new(label).strong())
                                        .truncate(),
                                );
                            }
                            ui.end_row();
                            for hit in hits {
                                ui.add_sized(
                                    [size_width, 0.0],
                                    egui::Label::new(format_size(hit.bytes)).truncate(),
                                );
                                let extension = hit.ext.as_deref().unwrap_or("(none)");
                                ui.add_sized(
                                    [extension_width, 0.0],
                                    egui::Label::new(extension).truncate(),
                                )
                                .on_hover_text(extension);
                                ui.add_sized(
                                    [path_width, 0.0],
                                    egui::Label::new(&hit.path).truncate(),
                                )
                                .on_hover_text(&hit.path);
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
        let stats = self.stats.get_or_insert_with(|| {
            with_snapshot(&self.paths, config, id, |conn| {
                let stats = query_stats(conn, id, 15)?;
                let growth = previous_of(conn, id)?
                    .map(|prev| {
                        growth_alerts(
                            conn,
                            prev,
                            id,
                            AlertOptions {
                                min_bytes: config.alert_min_bytes,
                                min_percent: config.alert_min_percent,
                                limit: 10,
                            },
                        )
                    })
                    .transpose()?;
                Ok((stats, growth))
            })
        });
        let (stats, growth) = match stats {
            Ok(stats) => (&stats.0, &stats.1),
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
                egui::Grid::new("growth-alerts").striped(true).show(ui, |ui| {
                    for alert in &growth.alerts {
                        ui.colored_label(colors.gold, format_delta(alert.delta_bytes));
                        ui.label(alert.percent.map_or_else(
                            || "new".to_owned(),
                            |p| format!("+{p:.0}%"),
                        ));
                        ui.add(egui::Label::new(&alert.path).truncate())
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
                    let width = (ui.available_width()
                        - text_width(ui, &share, TextStyle::Body)
                        - ui.spacing().item_spacing.x)
                        .clamp(0.0, 360.0);
                    ui.add(
                        egui::ProgressBar::new((ext.share_pct / 100.0) as f32)
                            .desired_width(width)
                            .fill(colors.gold_dim),
                    );
                    ui.label(share);
                });
            }
            ui.add_space(16.0);
            ui.heading("File age");
            egui::Grid::new("age-buckets").striped(true).show(ui, |ui| {
                ui.strong("Age");
                ui.strong("Files");
                ui.strong("Size");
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
        ui.horizontal_wrapped(|ui| {
            for (theme, label) in [(PanelTheme::Dark, "Dark"), (PanelTheme::Light, "Light")] {
                if ui.selectable_label(self.theme == theme, label).clicked() {
                    self.preference_error = Config::set_panel_preferences(
                        &self.paths.config,
                        theme,
                        self.config.window_preset,
                    )
                    .err();
                    if self.preference_error.is_none() {
                        self.config.panel_theme = theme;
                        self.theme = theme;
                        theme::apply(ui.ctx(), theme);
                        ui.ctx().request_repaint();
                    }
                }
            }
        });
        ui.add_space(12.0);
        ui.heading("Window size");
        ui.horizontal_wrapped(|ui| {
            for (preset, label) in [
                (WindowPreset::Compact, "Compact"),
                (WindowPreset::Standard, "Standard"),
                (WindowPreset::Wide, "Wide"),
                (WindowPreset::Maximized, "Maximized"),
            ] {
                if ui.selectable_label(self.preset == preset, label).clicked() {
                    self.preference_error = Config::set_panel_preferences(
                        &self.paths.config,
                        self.config.panel_theme,
                        preset,
                    )
                    .err();
                    if self.preference_error.is_none() {
                        self.config.window_preset = preset;
                        self.preset = preset;
                        self.nav.set_preset(
                            ui.ctx(),
                            preset.starts_maximized(),
                            size(preset.dimensions()),
                        );
                    }
                }
            }
        });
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
    Frame::NONE
        .stroke(Stroke::new(1.0_f32, colors.lining))
        .inner_margin(8)
        .show(ui, |ui| {
            ui.colored_label(colors.text_bright, error.to_string());
        });
}

#[derive(Default)]
struct Search {
    query: String,
    extension: String,
    hits: Option<Result<Vec<SearchHit>>>,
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

fn with_ledger<T>(
    paths: &Paths,
    config: &Config,
    read: impl FnOnce(Option<&Connection>) -> Result<T>,
) -> Result<T> {
    match open_read(&paths.db, config.busy_timeout_ms)? {
        Some(conn) => read_tx(&conn, || read(Some(&conn))),
        None => read(None),
    }
}

fn with_snapshot<T>(
    paths: &Paths,
    config: &Config,
    id: i64,
    read: impl FnOnce(&Connection) -> Result<T>,
) -> Result<T> {
    with_ledger(paths, config, |conn| {
        let conn =
            conn.ok_or_else(|| Error::Input(format!("completed snapshot {id} not found")))?;
        read(conn)
    })
}

fn read_snapshots(paths: &Paths, config: &Config) -> Result<Vec<Snapshot>> {
    with_ledger(paths, config, |conn| {
        conn.map(load_snapshots)
            .transpose()
            .map(Option::unwrap_or_default)
    })
}

fn load_snapshots(conn: &Connection) -> Result<Vec<Snapshot>> {
    let mut stmt = conn
        .prepare(
            "SELECT id, root, label, bytes, files, dirs FROM arkos_snapshots
             WHERE state = 'complete' ORDER BY started_at DESC, id DESC",
        )
        .map_err(map_db_err)?;
    let rows = stmt
        .query_map([], |row| {
            Ok(Snapshot {
                id: row.get(0)?,
                root: row.get(1)?,
                label: row.get(2)?,
                bytes: row.get(3)?,
                files: row.get(4)?,
                dirs: row.get(5)?,
            })
        })
        .map_err(map_db_err)?;
    rows.collect::<rusqlite::Result<_>>().map_err(map_db_err)
}

struct MapData {
    rows: Vec<DirRow>,
    children: HashMap<i64, Vec<usize>>,
    root: usize,
    truncated: bool,
}

fn load_map(conn: &Connection, id: i64) -> Result<Option<MapData>> {
    require_complete_snapshot(conn, id)?;
    let mut stmt = conn.prepare(MAP_QUERY).map_err(map_db_err)?;
    let mut rows = stmt
        .query_map(params![id, MAP_DEPTH, MAP_DIR_LIMIT + 1], |row| {
            Ok(DirRow {
                id: row.get(0)?,
                parent_id: row.get(1)?,
                path: row.get(2)?,
                name: row.get(3)?,
                depth: row.get(4)?,
                bytes: row.get(5)?,
            })
        })
        .map_err(map_db_err)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(map_db_err)?;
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
    color: MapColor,
    heat: Option<&'a HeatMap>,
}

impl MapStyle<'_> {
    /// The fill for a tile whose files are `tile`, starting from its depth shade, and a note for
    /// its tooltip.
    fn fill(&self, colors: &Palette, base: Color32, tile: Option<&TileHeat>) -> (Color32, String) {
        let Some(tile) = tile.filter(|_| self.heat.is_some()) else {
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
        match self.color.heat(tile) {
            Some(heat) => (heat_fill(base, colors.gold, heat), note),
            None => (base, note),
        }
    }
}

const HEAT_MAX_BLEND: f64 = 0.85;

fn heat_fill(base: Color32, gold: Color32, heat: f64) -> Color32 {
    let t = (heat.clamp(0.0, 1.0) * HEAT_MAX_BLEND) as f32;
    let mix = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8;
    Color32::from_rgb(
        mix(base.r(), gold.r()),
        mix(base.g(), gold.g()),
        mix(base.b(), gold.b()),
    )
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
    fn paint(&self, ui: &Ui, colors: &Palette, style: &MapStyle, area: Rect, index: usize) {
        if area.width() < 4.0 || area.height() < 4.0 {
            return;
        }
        let dir = &self.rows[index];
        let children = self.children.get(&dir.id).map_or(&[][..], Vec::as_slice);
        let inner = if index == self.root {
            area
        } else {
            let base = if dir.depth % 2 == 0 {
                colors.bg_panel
            } else {
                colors.bg_panel_2
            };
            let (fill, note) = style.fill(
                colors,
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
            ui.interact(area, ui.id().with(dir.id), Sense::hover())
                .on_hover_text(tooltip);
            Rect::from_min_max(area.min + vec2(2.0, 20.0), area.max - vec2(2.0, 2.0))
        };
        if (children.is_empty() && index != self.root)
            || inner.width() < 4.0
            || inner.height() < 4.0
        {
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
                self.paint(ui, colors, style, rect, child);
            } else if rect.width() >= 4.0 && rect.height() >= 4.0 {
                let label = if self.truncated {
                    "Other files and folders"
                } else {
                    "Files here"
                };
                let (fill, note) = style.fill(
                    colors,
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
        let parent = screenshot_parent(&path);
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
            let result = if let Some(image) = image {
                Some(save_screenshot(&self.path, &image))
            } else if requested_at.elapsed() >= SCREENSHOT_TIMEOUT {
                Some(Err(screenshot_io(
                    "capture panel screenshot",
                    io::Error::new(
                        io::ErrorKind::TimedOut,
                        "the renderer did not return a screenshot",
                    ),
                )))
            } else {
                None
            };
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

fn screenshot_parent(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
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
            .tempfile_in(screenshot_parent(path))?;
        write_png(temporary.as_file_mut(), image)?;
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

fn write_png(file: &mut File, image: &egui::ColorImage) -> io::Result<()> {
    let [width, height] = image.size;
    if width == 0 || height == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "screenshot image has zero width or height",
        ));
    }
    file.write_all(b"\x89PNG\r\n\x1a\n")?;
    let mut header = [0, 0, 0, 0, 0, 0, 0, 0, 8, 6, 0, 0, 0];
    header[..4].copy_from_slice(&(width as u32).to_be_bytes());
    header[4..8].copy_from_slice(&(height as u32).to_be_bytes());
    png_chunk(file, b"IHDR", &header)?;

    let mut scanlines = Vec::with_capacity(height * (1 + 4 * width));
    for row in image.pixels.chunks_exact(width) {
        scanlines.push(0);
        for pixel in row {
            scanlines.extend_from_slice(&pixel.to_array());
        }
    }
    let mut zlib = vec![0x78, 0x01];
    let (mut a, mut b) = (1u32, 0u32);
    let mut blocks = scanlines.chunks(u16::MAX as usize).peekable();
    while let Some(block) = blocks.next() {
        let length = block.len() as u16;
        zlib.push(u8::from(blocks.peek().is_none()));
        zlib.extend(length.to_le_bytes());
        zlib.extend((!length).to_le_bytes());
        zlib.extend_from_slice(block);
        for &byte in block {
            a = (a + u32::from(byte)) % 65521;
            b = (b + a) % 65521;
        }
    }
    zlib.extend(((b << 16) | a).to_be_bytes());
    png_chunk(file, b"IDAT", &zlib)?;
    png_chunk(file, b"IEND", &[])
}

fn png_chunk(file: &mut File, kind: &[u8; 4], bytes: &[u8]) -> io::Result<()> {
    let len = u32::try_from(bytes.len()).map_err(io::Error::other)?;
    let mut crc = u32::MAX;
    for &byte in kind.iter().chain(bytes) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (0u32.wrapping_sub(crc & 1)));
        }
    }
    file.write_all(&len.to_be_bytes())?;
    file.write_all(kind)?;
    file.write_all(bytes)?;
    file.write_all(&(!crc).to_be_bytes())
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
