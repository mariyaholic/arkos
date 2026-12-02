#![cfg(feature = "panel")]

mod support;

use arkos::config::{Config, PanelTheme, WindowPreset};
use arkos::exit::Exit;
use arkos::heat::{MapColor, TypeGroup};
use arkos::panel::{
    icon,
    navbar::{self, Tab},
    theme, Options, Panel,
};
use arkos::update::UpdateState;
use eframe::egui::{
    self, pos2, vec2, Context, Event, Key, Modifiers, PointerButton, RawInput, Rect,
    ViewportCommand,
};
use support::{batch, cli, code, stderr, write_files, Env};

fn frame(
    ctx: &Context,
    palette: &theme::Palette,
    logo: egui::TextureId,
    state: &mut navbar::NavbarState,
    size: (f32, f32),
    events: Vec<Event>,
) -> (navbar::NavbarLayout, Vec<ViewportCommand>, Vec<Event>) {
    let mut layout = None;
    let mut remaining = Vec::new();
    let output = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(size.0, size.1))),
            events,
            ..Default::default()
        },
        |ctx| {
            layout = Some(navbar::show(ctx, palette, logo, state));
            remaining = ctx.input(|input| input.events.clone());
        },
    );
    let mut viewports = output.viewport_output;
    let commands = viewports.remove(&egui::ViewportId::ROOT).unwrap().commands;
    (layout.unwrap(), commands, remaining)
}

#[test]
fn navbar_fits_both_themes_and_all_tested_sizes() {
    let sizes = [
        WindowPreset::Standard.dimensions(),
        WindowPreset::Compact.dimensions(),
        WindowPreset::MIN_SIZE,
    ];
    for (theme, size) in [PanelTheme::Dark, PanelTheme::Light]
        .into_iter()
        .flat_map(|theme| sizes.map(|size| (theme, size)))
    {
        let ctx = Context::default();
        theme::apply(&ctx, theme);
        let logo = icon::logo_texture(&ctx);
        let (layout, _, _) = frame(
            &ctx,
            theme::palette(theme),
            logo.id(),
            &mut navbar::NavbarState::default(),
            size,
            vec![],
        );
        let nav = layout.navbar_rect;
        assert_eq!(nav.min, pos2(0.0, 0.0));
        assert_eq!(nav.size(), vec2(size.0, 44.0));
        assert_eq!(
            layout.separator_rect,
            Rect::from_min_max(pos2(0.0, 43.0), nav.max)
        );
        assert_eq!(layout.logo_rect.size(), vec2(20.0, 20.0));
        assert_eq!(layout.logo_rect.left(), 12.0);
        assert_eq!(layout.name_rect.left() - layout.logo_rect.right(), 8.0);
        assert_eq!(layout.tab_rects[0].left() - layout.name_rect.right(), 10.0);
        assert_eq!(layout.control_rects[2].right(), size.0 - 12.0);
        assert_eq!(layout.horizontal_overflow, 0.0);
        assert!(layout.drag_rect.width() > 0.0, "{theme:?} {size:?}");
        assert_eq!(layout.drag_rect.left(), layout.tab_rects[3].right());
        assert_eq!(layout.drag_rect.right(), layout.control_rects[0].left());

        for (tab, rect) in Tab::ALL.into_iter().zip(layout.tab_rects) {
            assert_eq!(rect.height(), 32.0);
            assert_eq!(rect.center().y, nav.center().y);
            let label = ctx.fonts_mut(|fonts| {
                fonts.layout_no_wrap(
                    tab.label().into(),
                    egui::FontId::proportional(14.0),
                    egui::Color32::PLACEHOLDER,
                )
            });
            assert_eq!(rect.width(), label.size().x.ceil() + 24.0);
        }
        for rect in layout.control_rects {
            assert_eq!(rect.size(), vec2(36.0, 32.0));
            assert_eq!(rect.center().y, nav.center().y);
        }
        let left_to_right = [layout.logo_rect, layout.name_rect]
            .into_iter()
            .chain(layout.tab_rects)
            .chain([layout.drag_rect])
            .chain(layout.control_rects)
            .collect::<Vec<_>>();
        for pair in left_to_right.windows(2) {
            assert!(pair[0].right() <= pair[1].left());
        }
        for rect in left_to_right.into_iter().chain([layout.separator_rect]) {
            assert!(nav.contains_rect(rect), "{rect:?} outside {nav:?}");
        }
        let style = ctx.style();
        assert_eq!(style.spacing.item_spacing, vec2(8.0, 6.0));
        assert_eq!(style.spacing.button_padding, vec2(12.0, 6.0));
        assert_eq!(style.visuals.widgets.inactive.corner_radius, 4.into());
    }
}

#[test]
fn navbar_shrinks_tab_padding_when_cramped() {
    let ctx = Context::default();
    let logo = icon::logo_texture(&ctx);
    let (layout, _, _) = frame(
        &ctx,
        &theme::DARK,
        logo.id(),
        &mut navbar::NavbarState::default(),
        (420.0, 400.0),
        vec![],
    );
    assert_eq!(layout.horizontal_overflow, 0.0);
    assert!(layout.tab_rects[3].right() <= layout.control_rects[0].left());
    assert!(layout.tab_rects.iter().all(|rect| rect.height() == 32.0));
}

#[test]
fn f11_toggles_maximized_and_control_or_command_q_closes() {
    let ctx = Context::default();
    let logo = icon::logo_texture(&ctx);
    let mut state = navbar::NavbarState::default();
    let mut key_frame = |key, modifiers, pressed, repeat| {
        frame(
            &ctx,
            &theme::DARK,
            logo.id(),
            &mut state,
            WindowPreset::Standard.dimensions(),
            vec![Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat,
                modifiers,
            }],
        )
    };
    for (pressed, repeat, expected) in [
        (true, false, Some(true)),
        (true, true, None),
        (false, false, None),
        (true, false, Some(false)),
    ] {
        let (_, commands, _) = key_frame(Key::F11, Modifiers::NONE, pressed, repeat);
        if pressed {
            assert_eq!(
                commands,
                expected.map(ViewportCommand::Maximized).as_slice()
            );
        }
    }
    let (_, commands, remaining) = key_frame(Key::Escape, Modifiers::NONE, true, false);
    assert!(commands.is_empty());
    assert!(matches!(
        remaining.as_slice(),
        [Event::Key {
            key: Key::Escape,
            ..
        }]
    ));
    for modifiers in [Modifiers::NONE, Modifiers::CTRL, Modifiers::MAC_CMD] {
        let (_, commands, _) = key_frame(Key::Q, modifiers, true, false);
        if modifiers.is_none() {
            assert!(commands.is_empty());
        } else {
            assert_eq!(commands, [ViewportCommand::Close]);
        }
        key_frame(Key::Q, modifiers, false, false);
    }
    assert!(!state.maximized);
}

#[test]
fn all_tabs_fit_with_snapshot_data_at_minimum_compact_and_standard_sizes() {
    let (mut env, root) = Env::with_tree(
        "panel-layout",
        &[(&format!("file.{}", "ext".repeat(45)), 512)],
    );
    let report = env.scan(&root);
    support::exec(
        &env.conn,
        "UPDATE arkos_snapshots SET label = ? WHERE id = ?",
        ("A long snapshot label ".repeat(50), report.snapshot_id),
    );

    for theme in [PanelTheme::Dark, PanelTheme::Light] {
        for tab in Tab::ALL {
            let options = Options {
                tab,
                theme: Some(theme),
                ..Options::default()
            };
            let mut view = View::new(&env, Config::default(), options);
            for size in [
                WindowPreset::Standard.dimensions(),
                WindowPreset::MIN_SIZE,
                WindowPreset::Compact.dimensions(),
            ] {
                view.size = size;
                let output = view.draw();
                if tab == Tab::Search {
                    let button = text_center(&output, "Search", true).expect("search button");
                    view.click(button);
                    assert!(view.has_text("Path"));
                }
            }
        }
    }
}

struct View {
    ctx: Context,
    panel: Panel,
    size: (f32, f32),
}

impl View {
    fn new(env: &Env, config: Config, options: Options) -> Self {
        Self {
            ctx: Context::default(),
            panel: Panel::new(env.paths.clone(), config, options).unwrap(),
            size: WindowPreset::MIN_SIZE,
        }
    }

    fn on_tab(env: &Env, config: Config, tab: Tab) -> Self {
        Self::new(
            env,
            config,
            Options {
                tab,
                ..Options::default()
            },
        )
    }

    fn render(&mut self, events: Vec<Event>) -> egui::FullOutput {
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(self.size.0, self.size.1));
        self.ctx.run(
            RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ctx| {
                let content = self.panel.show(ctx);
                assert!(
                    content.left() >= 16.0 && content.right() <= screen.right() - 16.0,
                    "{content:?} outside {screen:?}"
                );
            },
        )
    }

    fn draw(&mut self) -> egui::FullOutput {
        self.render(vec![])
    }

    fn click(&mut self, pos: egui::Pos2) -> egui::FullOutput {
        self.render(vec![Event::PointerMoved(pos), click(pos, true)]);
        self.render(vec![click(pos, false)])
    }

    fn has_text(&mut self, label: &str) -> bool {
        text_center(&self.draw(), label, true).is_some()
    }

    fn press(&mut self, label: &str, in_body: bool) -> egui::FullOutput {
        let pos = text_center(&self.draw(), label, in_body)
            .unwrap_or_else(|| panic!("could not find {label:?}"));
        self.click(pos)
    }
}

fn text_shapes(output: &egui::FullOutput) -> impl Iterator<Item = &egui::epaint::TextShape> {
    output.shapes.iter().filter_map(|shape| match &shape.shape {
        egui::Shape::Text(text) => Some(text),
        _ => None,
    })
}

fn text_center(output: &egui::FullOutput, label: &str, in_body: bool) -> Option<egui::Pos2> {
    text_shapes(output)
        .find(|text| text.galley.text() == label && (text.pos.y >= navbar::HEIGHT) == in_body)
        .map(|text| text.pos + text.galley.size() / 2.0)
}

fn click(pos: egui::Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn settings_refreshes_cached_update_state_on_entry_and_refresh_click() {
    let (mut env, root) = Env::with_tree("panel-update-state", &[("backup/photo.jpg", 16)]);
    env.scan(&root);
    write_files(&root, &[("backup/photo.jpg", 48)]);
    env.scan(&root);
    let path = UpdateState::path(&env.paths.home);
    let save_error = |message: &str| {
        UpdateState {
            last_error: Some(message.into()),
            ..UpdateState::default()
        }
        .save(&path)
        .unwrap();
    };
    save_error("Initial error");
    let mut view = View::on_tab(&env, Config::default(), Tab::Settings);
    view.size = (680.0, 480.0);
    let policy = |mode| format!("Arkos {} · {mode} checks", env!("CARGO_PKG_VERSION"));
    let configure = |mode, bytes, percent| {
        support::write(
            &env.paths.config,
            format!(
            "update_check = \"{mode}\"\nalert_min_bytes = {bytes}\nalert_min_percent = {percent}\n"
        ),
        );
    };
    assert!(view.has_text("Initial error"));
    configure("daily", 1, 50);
    save_error("Reloaded on click");
    assert!(view.has_text("Initial error"));
    let output = view.press("Refresh", true);
    assert!(text_center(&output, "Reloaded on click", true).is_some());
    assert!(text_center(&output, &policy("daily"), true).is_some());
    view.press("Stats", false);
    let path = root.join("backup");
    assert!(view.has_text(&path.to_string_lossy()));

    view.press("Treemap", false);
    save_error("Reloaded on entry");
    configure("weekly", 2, 201);
    let output = view.press("Settings", false);
    assert!(text_center(&output, "Reloaded on entry", true).is_some());
    assert!(text_center(&output, &policy("weekly"), true).is_some());
    view.press("Stats", false);
    assert!(view.has_text("No folder grew past the thresholds."));

    view.press("Settings", false);
    support::write(&env.paths.config, "invalid");
    let message = Config::load(&env.paths.config).unwrap_err().to_string();
    view.press("Refresh", true);
    assert!(view.has_text(&message));
    configure("off", 1, 50);
    view.press("Refresh", true);
    assert!(!view.has_text(&message));
    assert!(view.has_text(&policy("off")));
}

#[test]
fn settings_highlights_the_observed_window_state_after_restore() {
    let env = Env::new("panel-maximized-preset");
    let mut view = View::new(
        &env,
        Config::default(),
        Options {
            preset: Some(WindowPreset::Maximized),
            tab: Tab::Settings,
            ..Options::default()
        },
    );
    let selected = view.draw();
    let fill = view.ctx.style().visuals.selection.bg_fill;
    let highlighted = |output: &egui::FullOutput| {
        let pos = text_center(output, "Maximized", true).unwrap();
        output.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Rect(rect)
                if rect.rect.contains(pos) && rect.fill == fill)
        })
    };
    assert!(highlighted(&selected));
    let key = |pressed| Event::Key {
        key: Key::F11,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    assert!(!highlighted(&view.render(vec![key(true)])));
    view.render(vec![key(false)]);
    assert!(highlighted(&view.render(vec![key(true)])));
}

#[test]
fn panel_reports_startup_errors_before_opening_a_window() {
    let env = Env::new("panel-startup");
    let panel = || {
        let mut cmd = cli(&env.paths.home);
        cmd.env_remove("EFRAME_SCREENSHOT_TO").arg("panel");
        cmd
    };
    let output = panel()
        .env("EFRAME_SCREENSHOT_TO", "ignored.png")
        .output()
        .unwrap();
    code(&output, Exit::Input.code());
    assert!(stderr(&output).contains("EFRAME_SCREENSHOT_TO"));

    let existing = env.root.join("existing.png");
    std::fs::write(&existing, b"existing").unwrap();
    let output = panel().arg("--screenshot").arg(&existing).output().unwrap();
    code(&output, Exit::Refused.code());
    assert_eq!(std::fs::read(existing).unwrap(), b"existing");
    let output = panel()
        .arg("--screenshot")
        .arg(env.root.join("missing/panel.png"))
        .output()
        .unwrap();
    code(&output, Exit::Input.code());

    let output = panel().args(["--snapshot", "1"]).output().unwrap();
    code(&output, Exit::Input.code());
    std::fs::write(&env.paths.config, "busy_timeout_ms = 10\n").unwrap();
    env.conn
        .execute_batch("PRAGMA journal_mode = DELETE; BEGIN EXCLUSIVE;")
        .unwrap();
    let output = panel().args(["--snapshot", "1"]).output().unwrap();
    code(&output, Exit::Busy.code());
    batch(&env.conn, "ROLLBACK;");

    env.conn.pragma_update(None, "user_version", 999).unwrap();
    let output = panel().args(["--snapshot", "1"]).output().unwrap();
    code(&output, Exit::Refused.code());
    assert!(stderr(&output).contains("ledger.newer"));
}

#[test]
fn panel_preferences_round_trip_without_losing_other_settings() {
    let env = Env::new("panel-preferences");
    let config = env.paths.config.clone();
    std::fs::write(&config, "snapshots_keep = 6\n").unwrap();
    for (theme, preset) in [
        (PanelTheme::Light, WindowPreset::Compact),
        (PanelTheme::Dark, WindowPreset::Wide),
        (PanelTheme::Light, WindowPreset::Maximized),
        (PanelTheme::Dark, WindowPreset::Standard),
    ] {
        Config::set_panel_preferences(&config, theme, preset).unwrap();
        let loaded = Config::load(&config).unwrap();
        assert_eq!(loaded.panel_theme, theme);
        assert_eq!(loaded.window_preset, preset);
        assert_eq!(loaded.snapshots_keep, 6);
    }

    let mut view = View::on_tab(&env, Config::load(&config).unwrap(), Tab::Settings);
    let preferences = || {
        let loaded = Config::load(&config).unwrap();
        (
            loaded.panel_theme,
            loaded.window_preset,
            loaded.snapshots_keep,
        )
    };
    Config::set_window_preset(&config, WindowPreset::Wide).unwrap();
    view.press("Light", true);
    let expected = (PanelTheme::Light, WindowPreset::Wide, 6);
    assert_eq!(preferences(), expected);

    Config::set_panel_theme(&config, PanelTheme::Dark).unwrap();
    view.press("Compact", true);
    let expected = (PanelTheme::Dark, WindowPreset::Compact, 6);
    assert_eq!(preferences(), expected);
}

#[test]
fn snapshot_controls_share_one_32_point_row_at_minimum_size() {
    use egui::accesskit::Role;

    let (mut env, root) = Env::with_tree("panel-snapshot-row", &[("sample.txt", 100)]);
    env.scan(&root);
    support::exec(
        &env.conn,
        "UPDATE arkos_snapshots SET label = ?",
        ["Long snapshot name\r\n".repeat(50)],
    );
    let mut view = View::new(&env, Config::default(), Options::default());
    view.ctx.enable_accesskit();
    let output = view.draw();
    let nodes = output.platform_output.accesskit_update.unwrap().nodes;
    let bounds = |role, accepts: fn(&egui::accesskit::Node) -> bool| {
        let (_, node) = nodes
            .iter()
            .find(|(_, n)| n.role() == role && accepts(n))
            .unwrap();
        node.bounds().unwrap()
    };
    let label = bounds(Role::Label, |n| n.label().or(n.value()) == Some("Snapshot"));
    let combo = bounds(Role::ComboBox, |n| {
        n.value().is_some_and(|v| v.starts_with("#"))
    });
    let refresh = bounds(Role::Button, |n| n.label().or(n.value()) == Some("Refresh"));
    for rect in [label, combo, refresh] {
        assert_eq!(rect.height(), 32.0, "{rect:?}");
        assert_eq!(rect.y0 + rect.y1, label.y0 + label.y1, "{rect:?}");
    }
    assert!(label.x1 <= combo.x0 && combo.x1 <= refresh.x0);
    assert!(refresh.x1 <= f64::from(WindowPreset::MIN_SIZE.0) - 16.0);
    let single_line = |output: &egui::FullOutput| {
        let label = text_shapes(output)
            .find(|text| text.galley.text().starts_with("#1 · Long"))
            .expect("snapshot label");
        assert!(!label.galley.text().contains(['\r', '\n']));
        assert_eq!(label.galley.rows.len(), 1);
    };
    single_line(&view.draw());
    view.click(pos2(
        ((combo.x0 + combo.x1) / 2.0) as f32,
        ((combo.y0 + combo.y1) / 2.0) as f32,
    ));
    let open = view.draw();
    let labels: Vec<_> = text_shapes(&open)
        .filter(|text| text.galley.text().starts_with("#1 · Long"))
        .collect();
    assert_eq!(labels.len(), 2, "closed control and popup entry");
    for label in labels {
        assert!(!label.galley.text().contains(['\r', '\n']));
        assert_eq!(label.galley.rows.len(), 1);
    }
}

#[test]
fn growth_alert_paths_use_the_space_left_by_the_numeric_columns() {
    let (mut env, root) = Env::with_tree("panel-growth", &[("backup/daily/archive.bin", 16)]);
    env.scan(&root);
    write_files(&root, &[("backup/daily/archive.bin", 48)]);
    env.scan(&root);
    let config = Config {
        alert_min_bytes: 1,
        ..Config::default()
    };
    let mut view = View::on_tab(&env, config, Tab::Stats);
    view.size = WindowPreset::Standard.dimensions();
    let output = view.draw();
    let path = root.join("backup").join("daily");
    let alert = text_shapes(&output)
        .find(|text| text.galley.text() == path.to_string_lossy())
        .expect("the growth alert path");
    assert!(!alert.galley.elided, "{:?}", alert.galley);
    assert!(alert.pos.x + alert.galley.size().x <= view.size.0 - 16.0);
}

#[test]
fn zero_percent_extension_has_a_track_without_a_gold_fill() {
    let (mut env, root) = Env::with_tree(
        "panel-extension-share",
        &[("zero.txt", 0), ("sample.bin", 1024)],
    );
    env.scan(&root);
    let mut view = View::on_tab(&env, Config::default(), Tab::Stats);
    let output = view.draw();
    let zero = text_center(&output, "txt", true).unwrap();
    let full = text_center(&output, "bin", true).unwrap();
    let shapes = output.shapes.iter().filter_map(|shape| match &shape.shape {
        egui::Shape::Rect(rect) => Some(rect),
        _ => None,
    });
    let tokens = &theme::DARK;
    let track = shapes
        .clone()
        .find(|rect| rect.fill == tokens.bg_input && rect.rect.y_range().contains(zero.y))
        .unwrap();
    assert_eq!(track.corner_radius, 2.into());
    assert_eq!(track.stroke, egui::Stroke::new(1.0_f32, tokens.line_subtle));
    assert_eq!(track.stroke_kind, egui::StrokeKind::Inside);
    let gold: Vec<_> = shapes.filter(|rect| rect.fill == tokens.gold_dim).collect();
    assert!(gold.iter().any(|rect| rect.rect.y_range().contains(full.y)));
    assert!(gold.iter().all(|rect| !rect.rect.intersects(track.rect)));
}

fn tile_fill(output: &egui::FullOutput, label: &str) -> egui::Color32 {
    let pos = text_center(output, label, true).unwrap();
    output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Rect(rect)
                if rect.stroke.color == theme::DARK.gold_dim && rect.rect.contains(pos) =>
            {
                Some(rect.fill)
            }
            _ => None,
        })
        .unwrap()
}

#[test]
fn treemap_drills_down_and_drops_snapshot_state_on_switch_and_refresh() {
    let (mut env, root) = Env::with_tree(
        "panel-cache",
        &[("alpha/nested/first.mp4", 4096), ("other/file.bin", 2048)],
    );
    let first = env.scan(&root).snapshot_id;
    std::fs::remove_dir_all(root.join("alpha")).unwrap();
    write_files(&root, &[("beta/second.mkv", 4096)]);
    let second = env.scan(&root).snapshot_id;
    batch(
        &env.conn,
        &format!(
            "UPDATE arkos_snapshots SET label='Before' WHERE id={first};
        UPDATE arkos_snapshots SET label='After' WHERE id={second};"
        ),
    );
    let options = Options {
        snapshot: Some(first),
        map_color: MapColor::Type(TypeGroup::Video),
        ..Options::default()
    };
    let mut view = View::new(&env, Config::default(), options);
    view.press("nested", true);
    let output = view.draw();
    assert!(text_center(&output, "alpha", true).is_some());
    assert!(text_center(&output, "Files here", true).is_some());
    assert!(text_center(&output, "other", true).is_none());
    view.press("alpha", true);
    assert!(view.has_text("nested"));
    view.press("Root", true);
    assert!(view.has_text("other"));
    view.press("alpha", true);
    view.press("Search", false);
    view.press("Search", true);
    assert!(view.has_text("Path"));
    view.press("Stats", false);
    assert!(view.has_text("mp4"));

    view.press(&format!("#{first} · Before"), true);
    view.press(&format!("#{second} · After"), true);
    assert!(view.has_text("mkv"));
    assert!(!view.has_text("mp4"));
    view.press("Search", false);
    assert!(!view.has_text("Path"));
    view.press("Search", true);
    assert!(view.has_text("Path"));
    view.press("Treemap", false);
    let colors = &theme::DARK;
    let hot = colors.bg_panel_2.lerp_to_gamma(colors.gold, 0.85);
    assert_eq!(tile_fill(&view.draw(), "beta"), hot);
    view.press("beta", true);
    assert!(!view.has_text("other"));

    support::exec(
        &env.conn,
        "UPDATE arkos_files SET ext = 'txt' WHERE snapshot_id = ? AND ext = 'mkv'",
        [second],
    );
    view.press("Refresh", true);
    assert!(view.has_text("other"));
    assert_eq!(tile_fill(&view.draw(), "beta"), colors.bg_panel_2);
    view.press("Search", false);
    assert!(!view.has_text("Path"));
    view.press("Stats", false);
    assert!(view.has_text("txt"));
}

#[test]
fn env_removes_the_directory_after_closing_the_ledger() {
    let env = Env::new("panel-env-drop");
    let root = env.root.to_path_buf();
    assert!(env.paths.db.is_file());
    batch(&env.conn, "BEGIN IMMEDIATE;");
    drop(env);
    assert!(
        !root.exists(),
        "leftover fixture directory {}",
        root.display()
    );
}
