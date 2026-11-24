#![cfg(feature = "panel")]

mod support;

use arkos::config::{Config, PanelTheme, WindowPreset};
use arkos::exit::Exit;
use arkos::panel::{icon, navbar, theme, Options, Panel};
use arkos::update::UpdateState;
use eframe::egui::{
    self, pos2, vec2, Context, Event, Key, Modifiers, PointerButton, RawInput, Rect,
    ViewportCommand,
};
use std::process::Command;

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
    let mut env = support::Env::new("panel-layout");
    let root = env.root.join("scan");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join(format!("file.{}", "ext".repeat(45))), [0; 512]).unwrap();
    let report = env.scan(&root);
    env.conn
        .execute(
            "UPDATE arkos_snapshots SET label = ? WHERE id = ?",
            ("A long snapshot label ".repeat(50), report.snapshot_id),
        )
        .unwrap();

    for theme in [PanelTheme::Dark, PanelTheme::Light] {
        for tab in navbar::Tab::ALL {
            let ctx = Context::default();
            let mut panel = Panel::new(
                env.paths.clone(),
                Config::default(),
                Options {
                    tab,
                    theme: Some(theme),
                    ..Options::default()
                },
            )
            .unwrap();
            for size in [
                WindowPreset::Standard.dimensions(),
                WindowPreset::MIN_SIZE,
                WindowPreset::Compact.dimensions(),
            ] {
                let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(size.0, size.1));
                let mut render = |events| {
                    ctx.run(
                        RawInput {
                            screen_rect: Some(screen),
                            events,
                            ..Default::default()
                        },
                        |ctx| {
                            let content = panel.show(ctx);
                            assert!(
                                content.left() >= 16.0 && content.right() <= screen.right() - 16.0,
                                "{theme:?} {tab:?} at {size:?}: {content:?} outside {screen:?}"
                            );
                        },
                    )
                };
                let output = render(vec![]);
                if tab == navbar::Tab::Search {
                    let button = text_center(&output, "Search", true).expect("search button");
                    render(vec![Event::PointerMoved(button), click(button, true)]);
                    render(vec![click(button, false)]);
                    assert!(text_center(&render(vec![]), "Path", true).is_some());
                }
            }
        }
    }
}

fn text_center(output: &egui::FullOutput, label: &str, in_body: bool) -> Option<egui::Pos2> {
    output.shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::Text(text)
            if text.galley.text() == label && (text.pos.y >= navbar::HEIGHT) == in_body =>
        {
            Some(text.pos + text.galley.size() / 2.0)
        }
        _ => None,
    })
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
    let mut panel = Panel::new(
        env.paths.clone(),
        Config::default(),
        Options {
            tab: navbar::Tab::Settings,
            ..Options::default()
        },
    )
    .unwrap();
    let ctx = Context::default();
    let mut render = |events| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(680.0, 480.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                panel.show(ctx);
            },
        )
    };
    let output = render(vec![]);
    assert!(text_center(&output, "Initial error", true).is_some());
    save_error("Reloaded on click");
    let output = render(vec![]);
    assert!(text_center(&output, "Initial error", true).is_some());
    let refresh = text_center(&output, "Refresh", true).unwrap();
    render(vec![Event::PointerMoved(refresh), click(refresh, true)]);
    let output = render(vec![click(refresh, false)]);
    assert!(text_center(&output, "Reloaded on click", true).is_some());

    let treemap = text_center(&output, "Treemap", false).unwrap();
    render(vec![Event::PointerMoved(treemap), click(treemap, true)]);
    let output = render(vec![click(treemap, false)]);
    save_error("Reloaded on entry");
    let settings = text_center(&output, "Settings", false).unwrap();
    render(vec![Event::PointerMoved(settings), click(settings, true)]);
    let output = render(vec![click(settings, false)]);
    assert!(text_center(&output, "Reloaded on entry", true).is_some());
}

#[test]
fn panel_reports_startup_errors_before_opening_a_window() {
    let env = support::Env::new("panel-startup");
    let panel = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_arkos"));
        cmd.env("ARKOS_HOME", &env.paths.home)
            .env_remove("EFRAME_SCREENSHOT_TO")
            .arg("panel");
        cmd
    };
    let output = panel()
        .env("EFRAME_SCREENSHOT_TO", "ignored.png")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(Exit::Input.code()));
    assert!(String::from_utf8_lossy(&output.stderr).contains("EFRAME_SCREENSHOT_TO"));

    let existing = env.root.join("existing.png");
    std::fs::write(&existing, b"existing").unwrap();
    let output = panel().arg("--screenshot").arg(&existing).output().unwrap();
    assert_eq!(output.status.code(), Some(Exit::Refused.code()));
    assert_eq!(std::fs::read(existing).unwrap(), b"existing");
    let output = panel()
        .arg("--screenshot")
        .arg(env.root.join("missing/panel.png"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(Exit::Input.code()));

    let output = panel().args(["--snapshot", "1"]).output().unwrap();
    assert_eq!(output.status.code(), Some(Exit::Input.code()));
    std::fs::write(&env.paths.config, "busy_timeout_ms = 10\n").unwrap();
    env.conn
        .execute_batch("PRAGMA journal_mode = DELETE; BEGIN EXCLUSIVE;")
        .unwrap();
    let output = panel().args(["--snapshot", "1"]).output().unwrap();
    assert_eq!(output.status.code(), Some(Exit::Busy.code()));
    env.conn.execute_batch("ROLLBACK;").unwrap();

    env.conn.pragma_update(None, "user_version", 999).unwrap();
    let output = panel().args(["--snapshot", "1"]).output().unwrap();
    assert_eq!(output.status.code(), Some(Exit::Refused.code()));
    assert!(String::from_utf8_lossy(&output.stderr).contains("ledger.newer"));
}

#[test]
fn panel_preferences_round_trip_without_losing_other_settings() {
    let root = support::temp_dir("panel-preferences");
    let config = root.join("arkos.toml");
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
    std::fs::remove_dir_all(root).unwrap();
}
