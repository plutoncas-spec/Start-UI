//! Systems -> Games -> Back navigation on the two full-width screens.

use std::path::PathBuf;
use std::time::Instant;

use start_core::{Action, AppState, Catalog, Effect, Game, PlatformSnapshot, Route, System};
use start_gfx::{Color, Framebuffer, TextRenderer};
use start_ui::{render, Backdrops, Layout};

/// A selected row must be distinguished by pure white text alone: no stripe,
/// no background fill, and no shift in the text margins.
fn assert_only_text_selection(fb: &Framebuffer, layout: &Layout, row_y: i32, row_h: i32) {
    let pixels = fb.pixels();
    let y = row_y as usize;
    assert_eq!(
        pixels[y * 720 + layout.list.x as usize],
        Color::BLACK.0,
        "selection must not draw a left accent bar"
    );
    assert_eq!(
        pixels[y * 720 + layout.list.right() as usize - 3],
        Color::BLACK.0,
        "selection must not draw a row background"
    );
    let white = Color::WHITE.0;
    let has_white = (row_y..row_y + row_h).any(|py| {
        (layout.list.x..layout.list.right())
            .any(|px| pixels[py as usize * 720 + px as usize] == white)
    });
    assert!(has_white, "selected text must be pure white");
}

fn catalog() -> Catalog {
    let mut catalog = Catalog::default();
    let games = (0..3)
        .map(|index| Game {
            name: format!("Test Game {index}"),
            path: PathBuf::from(format!("game {index}.gba")),
        })
        .collect();
    catalog.systems.push(System {
        name: "Game Boy Advance".into(),
        tag: "GBA".into(),
        dir: PathBuf::from("Game Boy Advance (GBA)"),
        games,
    });
    catalog
}

#[test]
fn systems_games_and_back_use_full_width_rows() {
    let catalog = catalog();
    let text = TextRenderer::embedded().unwrap();
    let mut fb = Framebuffer::new(720, 480);
    let layout = Layout::new(720, 480);
    let mut state = AppState::new(PlatformSnapshot::mock());
    let now = Instant::now();

    // Screen 1 is the boot screen; its selected row uses white text only.
    assert_eq!(state.route, Route::Systems);
    state.ensure_visible(layout.rows, layout.game_rows, &catalog);
    fb.clear(Color::BLACK);
    render(
        &mut fb,
        &text,
        &state,
        &catalog,
        &layout,
        &Backdrops::none(),
        None,
        false,
        now,
    );
    assert_only_text_selection(
        &fb,
        &layout,
        layout.systems_rows_y(1),
        start_ui::theme::ROW_HEIGHT - 2 * start_ui::theme::ROW_INSET,
    );

    // A opens the games screen; Down picks the second game; B returns and the
    // system stays selected.
    assert_eq!(
        state.handle(Action::Confirm, &catalog, now),
        Effect::Route(Route::Games)
    );
    assert_eq!(state.route, Route::Games);
    state.ensure_visible(layout.rows, layout.game_rows, &catalog);
    fb.clear(Color::BLACK);
    render(
        &mut fb,
        &text,
        &state,
        &catalog,
        &layout,
        &Backdrops::none(),
        None,
        false,
        now,
    );
    // Fase 3: la vista de juegos muestra tarjeta de metadatos (no filas de lista).
    let white = Color::WHITE.0;
    let has_white = fb.pixels().iter().any(|p| *p == white);
    assert!(has_white, "games screen must render selected metadata/text");

    assert_eq!(state.handle(Action::Down, &catalog, now), Effect::None);
    assert_eq!(state.game_sel, 1);
    assert_eq!(state.handle(Action::Back, &catalog, now), Effect::Back);
    assert_eq!(state.route, Route::Systems);
    assert_eq!(state.system_sel, 0);

    // Reopening the system: navegación por pila restaura el frame al entrar.
    assert_eq!(
        state.handle(Action::Confirm, &catalog, now),
        Effect::Route(Route::Games)
    );
    assert_eq!(state.game_sel, 0);
}
