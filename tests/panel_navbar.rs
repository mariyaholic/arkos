#![cfg(feature = "panel")]

mod support;

use arkos::config::{Config, PanelTheme, WindowPreset};
use arkos::exit::Exit;
use arkos::heat::{MapColor, TypeGroup};
use arkos::panel::{icon, navbar, theme, Options, Panel};
use arkos::update::UpdateState;
use eframe::egui::{
    self, pos2, vec2, Context, Event, Key, Modifiers, PointerButton, RawInput, Rect,
    ViewportCommand,
};
use support::{batch, cli, code, stderr, tree, write_files, Env};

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
    let commands = output.viewport_output[&egui::ViewportId::ROOT]
        .commands
        .clone();
    (layout.unwrap(), commands, remaining)
}

#[test]
fn navbar_fits_both_themes_and_all_tested_sizes() {
    let standard = WindowPreset::Standard.dimensions();
    let compact = WindowPreset::Compact.dimensions();
    for (theme, size) in [
        (PanelTheme::Dark, standard),
        (PanelTheme::Light, standard),
        (PanelTheme::Dark, compact),
        (PanelTheme::Light, compact),
        (PanelTheme::Dark, WindowPreset::MIN_SIZE),
        (PanelTheme::Light, WindowPreset::MIN_SIZE),
    ] {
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

        for (tab, rect) in navbar::Tab::ALL.into_iter().zip(layout.tab_rects) {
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
    assert_eq!(
        key_frame(Key::F11, Modifiers::NONE, true, false).1,
        [ViewportCommand::Maximized(true)]
    );
    assert!(key_frame(Key::F11, Modifiers::NONE, true, true)
        .1
        .is_empty());
    key_frame(Key::F11, Modifiers::NONE, false, false);
    assert_eq!(
        key_frame(Key::F11, Modifiers::NONE, true, false).1,
        [ViewportCommand::Maximized(false)]
    );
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
    let mut env = Env::new("panel-layout");
    let root = tree(&env.root, &[(&format!("file.{}", "ext".repeat(45)), 512)]);
    let report = env.scan(&root);
    env.conn
        .execute(
            "UPDATE arkos_snapshots SET label = ? WHERE id = ?",
            ("A long snapshot label ".repeat(50), report.snapshot_id),
        )
        .unwrap();

    for theme in [PanelTheme::Dark, PanelTheme::Light] {
        for tab in navbar::Tab::ALL {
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
                if tab == navbar::Tab::Search {
                    let button = text_center(&output, "Search", true).expect("search button");
                    view.click(button);
                    assert!(text_center(&view.draw(), "Path", true).is_some());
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
    let env = support::Env::new("panel-update-state");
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
    let mut view = View::new(
        &env,
        Config::default(),
        Options {
            tab: navbar::Tab::Settings,
            ..Options::default()
        },
    );
    view.size = (680.0, 480.0);
    assert!(text_center(&view.draw(), "Initial error", true).is_some());
    save_error("Reloaded on click");
    assert!(text_center(&view.draw(), "Initial error", true).is_some());
    assert!(text_center(&view.press("Refresh", true), "Reloaded on click", true).is_some());
    view.press("Treemap", false);
    save_error("Reloaded on entry");
    let output = view.press("Settings", false);
    assert!(text_center(&output, "Reloaded on entry", true).is_some());
}

#[test]
fn panel_reports_startup_errors_before_opening_a_window() {
    let env = support::Env::new("panel-startup");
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
    env.conn.execute_batch("ROLLBACK;").unwrap();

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

    let mut view = View::new(
        &env,
        Config::load(&config).unwrap(),
        Options {
            tab: navbar::Tab::Settings,
            ..Options::default()
        },
    );
    Config::set_window_preset(&config, WindowPreset::Wide).unwrap();
    view.press("Light", true);
    let loaded = Config::load(&config).unwrap();
    assert_eq!(
        (
            loaded.panel_theme,
            loaded.window_preset,
            loaded.snapshots_keep
        ),
        (PanelTheme::Light, WindowPreset::Wide, 6)
    );

    Config::set_panel_theme(&config, PanelTheme::Dark).unwrap();
    view.press("Compact", true);
    let loaded = Config::load(&config).unwrap();
    assert_eq!(
        (
            loaded.panel_theme,
            loaded.window_preset,
            loaded.snapshots_keep
        ),
        (PanelTheme::Dark, WindowPreset::Compact, 6)
    );
}

#[test]
fn snapshot_controls_share_one_32_point_row_at_minimum_size() {
    use egui::accesskit::Role;

    let mut env = Env::new("panel-snapshot-row");
    let root = tree(&env.root, &[("sample.txt", 100)]);
    env.scan(&root);
    env.conn
        .execute(
            "UPDATE arkos_snapshots SET label = ?",
            ["Long snapshot name\n".repeat(50)],
        )
        .unwrap();
    let mut view = View::new(&env, Config::default(), Options::default());
    view.ctx.enable_accesskit();
    let output = view.draw();
    let nodes = output.platform_output.accesskit_update.unwrap().nodes;
    let bounds = |role, name: Option<&str>| {
        nodes
            .iter()
            .find_map(|(_, node)| {
                (node.role() == role
                    && name.is_none_or(|name| node.label().or(node.value()) == Some(name)))
                .then(|| node.bounds().unwrap())
            })
            .unwrap()
    };
    let label = bounds(Role::Label, Some("Snapshot"));
    let combo = nodes
        .iter()
        .find_map(|(_, node)| {
            (node.role() == Role::ComboBox && node.value().is_some_and(|v| v.starts_with("#")))
                .then(|| node.bounds().unwrap())
        })
        .unwrap();
    let refresh = bounds(Role::Button, Some("Refresh"));
    for rect in [label, combo, refresh] {
        assert_eq!(rect.height(), 32.0, "{rect:?}");
        assert_eq!(rect.y0 + rect.y1, label.y0 + label.y1, "{rect:?}");
    }
    assert!(label.x1 <= combo.x0 && combo.x1 <= refresh.x0);
    assert!(refresh.x1 <= f64::from(WindowPreset::MIN_SIZE.0) - 16.0);
}

#[test]
fn growth_alert_paths_use_the_space_left_by_the_numeric_columns() {
    let mut env = Env::new("panel-growth");
    let root = tree(&env.root, &[("backup/daily/archive.bin", 16)]);
    env.scan(&root);
    write_files(&root, &[("backup/daily/archive.bin", 48)]);
    env.scan(&root);
    let config = Config {
        alert_min_bytes: 1,
        ..Config::default()
    };
    let mut view = View::new(
        &env,
        config,
        Options {
            tab: navbar::Tab::Stats,
            ..Options::default()
        },
    );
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
    let mut env = Env::new("panel-extension-share");
    let root = tree(&env.root, &[("zero.txt", 0), ("sample.bin", 1024)]);
    env.scan(&root);
    let mut view = View::new(
        &env,
        Config::default(),
        Options {
            tab: navbar::Tab::Stats,
            ..Options::default()
        },
    );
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
    let mut env = Env::new("panel-cache");
    let root = tree(
        &env.root,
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
    assert!(text_center(&view.draw(), "nested", true).is_some());
    view.press("Root", true);
    assert!(text_center(&view.draw(), "other", true).is_some());
    view.press("alpha", true);
    view.press("Search", false);
    view.press("Search", true);
    assert!(text_center(&view.draw(), "Path", true).is_some());
    view.press("Stats", false);
    assert!(text_center(&view.draw(), "mp4", true).is_some());

    view.press(&format!("#{first} · Before"), true);
    view.press(&format!("#{second} · After"), true);
    assert!(text_center(&view.draw(), "mkv", true).is_some());
    assert!(text_center(&view.draw(), "mp4", true).is_none());
    view.press("Search", false);
    assert!(text_center(&view.draw(), "Path", true).is_none());
    view.press("Search", true);
    assert!(text_center(&view.draw(), "Path", true).is_some());
    view.press("Treemap", false);
    let colors = &theme::DARK;
    let hot = colors.bg_panel_2.lerp_to_gamma(colors.gold, 0.85);
    assert_eq!(tile_fill(&view.draw(), "beta"), hot);
    view.press("beta", true);
    assert!(text_center(&view.draw(), "other", true).is_none());

    env.conn
        .execute(
            "UPDATE arkos_files SET ext = 'txt' WHERE snapshot_id = ? AND ext = 'mkv'",
            [second],
        )
        .unwrap();
    view.press("Refresh", true);
    assert!(text_center(&view.draw(), "other", true).is_some());
    assert_eq!(tile_fill(&view.draw(), "beta"), colors.bg_panel_2);
    view.press("Search", false);
    assert!(text_center(&view.draw(), "Path", true).is_none());
    view.press("Stats", false);
    assert!(text_center(&view.draw(), "txt", true).is_some());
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
