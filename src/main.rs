//! Ferrite — a native Spotify client on Rune (Windows and Linux).
//! `cargo run` opens the window; debug builds also support `--snap out.png --scene library`.

#![forbid(unsafe_code)]
#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

mod api;
mod auth;
mod collection;
mod detail;
mod eq;
mod eq_page;
#[cfg(debug_assertions)]
mod fixtures;
mod icons;
mod img;
mod keys;
mod library;
mod login;
mod lyrics;
mod lyrics_sources;
mod menus;
mod model;
#[cfg(target_os = "linux")]
mod mpris;
mod pages;
mod playback;
mod player;
mod player_api;
mod player_bar;
mod player_events;
mod popovers;
mod queue_ops;
mod search;
mod settings;
mod spotify_web;
mod state;
mod store;
mod theme;
mod tracklist;
mod view;
mod widgets;

use rune::{App, AppSpec, Cx, El};
use state::State;

fn view(s: &State, cx: &mut Cx<State>) -> El {
    view::root(s, cx)
}

fn main() {
    let _ = rune::set_app_icon(include_bytes!("../assets/ferrite.png").to_vec());
    rune::set_app_id("dev.ferrite.Ferrite");
    // Integration tests launch many headless copies side by side; let debug builds opt out.
    #[cfg(debug_assertions)]
    let claim_instance = std::env::var_os("FERRITE_TEST_DISABLE_SINGLE_INSTANCE").is_none();
    #[cfg(not(debug_assertions))]
    let claim_instance = true;
    if claim_instance && !rune::single_instance("dev.ferrite.Ferrite") {
        return;
    }
    let mut spec = AppSpec::new(
        "Ferrite",
        (1280.0, 800.0),
        || unreachable!("state comes from App::init"),
        view,
    );
    spec.min_size = Some((1024.0, 600.0));
    spec.setup = Some(|s: &mut State, waker| s.attach_setup(waker));
    spec.poll = Some(state::poll);
    #[cfg(debug_assertions)]
    {
        spec.scenes = fixtures::scenes();
    }
    let startup = store::load_settings();
    let startup_borderless = startup.borderless;
    let startup_fullscreen = startup.fullscreen;
    let startup_launch = if store::take_next_launch_normal() {
        store::StartupMode::Normal
    } else {
        store::StartupMode::from_process_args()
    };
    let startup_visible = startup_launch == store::StartupMode::Normal;
    let mut app = App::new(spec);
    if startup_borderless || !startup_visible {
        app = app.window_options(
            rune::WindowOptions::default()
                .borderless(startup_borderless)
                .visible(startup_visible),
        );
    }
    let app = app
        .full_screen(startup_fullscreen)
        .color_scheme(rune::ColorScheme::System)
        .media_keys()
        .on_key_capture(keys::handle_key_capture)
        .keep_running()
        .on_close(state::on_close);
    let handle = app.handle();
    let init_handle = handle.clone();
    if startup_launch == store::StartupMode::Minimized {
        handle.show();
        handle.minimize();
    }
    app.init(move || State::new(init_handle, startup_launch))
        .on_ready(move |window| {
            if startup_borderless && !startup_fullscreen {
                // Borderless windowed-fullscreen: fill the current display like a
                // fullscreen window, but stay a normal window so drag/resize work.
                if let Some(d) = window.display() {
                    let [x, y, w, h] = d.native_bounds();
                    let wayland = matches!(d.native_id(), Some(rune::NativeDisplayId::Wayland(_)));
                    let scale = if wayland {
                        1.0
                    } else if d.scale.is_finite() && d.scale > 0.0 {
                        d.scale
                    } else {
                        1.0
                    };
                    window.set_outer_frame(
                        (x / scale, y / scale),
                        ((w / scale) as f32, (h / scale) as f32),
                    );
                }
            }
            handle.update(|s, tx| {
                tx.instant();
                if s.display_name.is_none() {
                    tx.focus("client-id", true);
                }
            })
        })
        .on_quit(state::on_quit)
        .run();
}
