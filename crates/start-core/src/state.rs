use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::catalog::{Catalog, Game, System};
use crate::input::Action;
use crate::settings::ClockSettings;
use crate::status::PlatformSnapshot;

pub const MENU_ITEMS: usize = 4;
pub const MENU_RESUME: usize = 0;
pub const MENU_SETTINGS: usize = 1;
pub const MENU_RESET: usize = 2;
pub const MENU_POWER_OFF: usize = 3;

/// Full-screen destinations. Systems and Games are independent, single-column
/// screens; Settings is a plugin module drawn over the same shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Route {
    #[default]
    Systems,
    Games,
    Settings,
    About,
    Clock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overlay {
    None,
    Menu,
}

/// Side effect requested by the state machine. The app decides how to run it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    None,
    Launch,
    Quit,
    Reset,
    PowerOff,
    /// Absolute 0..10 backlight level, already clamped by the module.
    Brightness(u8),
    /// Relative volume step in the 0..20 range.
    Volume(i8),
    Wifi(bool),
    SetClock(ClockSettings),
    Route(Route),
}

/// Position saved before a launch so the boot script can restore the exact
/// screen and game after `minarch` exits and Start-UI is started again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Navigation {
    pub route: Route,
    pub system_sel: usize,
    pub game_sel: usize,
}

impl Navigation {
    /// Written under the resolved userdata directory.
    pub const FILE: &'static str = "navigation.toml";

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let text = toml::to_string(self)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        std::fs::write(dir.join(Self::FILE), text)
    }

    pub fn load(dir: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(dir.join(Self::FILE)).ok()?;
        toml::from_str(&text).ok()
    }
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub text: String,
    pub until: Instant,
}

/// All mutable UI state. Owned by the event loop and borrowed by the renderer.
#[derive(Debug, Clone)]
pub struct AppState {
    pub route: Route,
    pub settings_return: Route,
    pub overlay: Overlay,
    pub system_sel: usize,
    pub game_sel: usize,
    pub system_scroll: usize,
    pub game_scroll: usize,
    pub system_page: usize,
    pub game_page: usize,
    pub menu_sel: usize,
    pub status: PlatformSnapshot,
    pub toast: Option<Toast>,
    pub launch_block_until: Option<Instant>,
    pub dirty: bool,
    pub demo: bool,
}

impl AppState {
    pub fn new(status: PlatformSnapshot) -> Self {
        Self {
            route: Route::Systems,
            settings_return: Route::Systems,
            overlay: Overlay::None,
            system_sel: 0,
            game_sel: 0,
            system_scroll: 0,
            game_scroll: 0,
            system_page: 1,
            game_page: 1,
            menu_sel: 0,
            status,
            toast: None,
            launch_block_until: None,
            dirty: true,
            demo: false,
        }
    }

    pub fn selected_system<'a>(&self, catalog: &'a Catalog) -> Option<&'a System> {
        catalog.system(self.system_sel)
    }

    pub fn selected_game<'a>(&self, catalog: &'a Catalog) -> Option<&'a Game> {
        catalog.games(self.system_sel).get(self.game_sel)
    }

    /// Position to persist. Settings is never restored directly: it falls back
    /// to the screen that opened it.
    pub fn navigation(&self) -> Navigation {
        Navigation {
            route: if matches!(self.route, Route::Settings | Route::About | Route::Clock) {
                self.settings_return
            } else {
                self.route
            },
            system_sel: self.system_sel,
            game_sel: self.game_sel,
        }
    }

    /// Apply a saved position, clamping it to the catalog discovered on boot.
    pub fn restore(&mut self, nav: Navigation, catalog: &Catalog) {
        self.system_sel = nav.system_sel.min(catalog.systems.len().saturating_sub(1));
        let games = catalog.game_count(self.system_sel);
        self.game_sel = if games == 0 {
            0
        } else {
            nav.game_sel.min(games - 1)
        };
        self.system_scroll = 0;
        self.game_scroll = 0;
        self.route = if nav.route == Route::Games && games > 0 {
            Route::Games
        } else {
            Route::Systems
        };
        self.settings_return = self.route;
        self.overlay = Overlay::None;
        self.dirty = true;
    }

    pub fn handle(&mut self, action: Action, catalog: &Catalog, now: Instant) -> Effect {
        if self.input_blocked(now) {
            return Effect::None;
        }
        self.dirty = true;

        if self.overlay == Overlay::Menu {
            return self.handle_menu(action);
        }

        match self.route {
            Route::Settings => match action {
                Action::Back | Action::Menu => {
                    self.route = self.settings_return;
                    Effect::Route(self.route)
                }
                Action::Quit => Effect::Quit,
                _ => Effect::None,
            },
            Route::Systems => self.handle_systems(action, catalog, now),
            Route::Games => self.handle_games(action, catalog),
            Route::About | Route::Clock => match action {
                Action::Back | Action::Menu => {
                    self.route = Route::Settings;
                    Effect::Route(Route::Settings)
                }
                _ => Effect::None,
            },
        }
    }

    fn handle_menu(&mut self, action: Action) -> Effect {
        match action {
            Action::Up => {
                self.menu_sel = (self.menu_sel + MENU_ITEMS - 1) % MENU_ITEMS;
                Effect::None
            }
            Action::Down => {
                self.menu_sel = (self.menu_sel + 1) % MENU_ITEMS;
                Effect::None
            }
            Action::Confirm => match self.menu_sel {
                MENU_RESUME => {
                    self.overlay = Overlay::None;
                    Effect::None
                }
                MENU_SETTINGS => {
                    self.overlay = Overlay::None;
                    self.settings_return = self.route;
                    self.route = Route::Settings;
                    Effect::Route(Route::Settings)
                }
                MENU_RESET => Effect::Reset,
                MENU_POWER_OFF => Effect::PowerOff,
                _ => Effect::None,
            },
            Action::Back | Action::Menu => {
                self.overlay = Overlay::None;
                Effect::None
            }
            Action::Quit => Effect::Quit,
            _ => Effect::None,
        }
    }

    fn handle_systems(&mut self, action: Action, catalog: &Catalog, now: Instant) -> Effect {
        let systems = catalog.systems.len();
        match action {
            Action::Up => {
                self.move_system(-1, systems);
                Effect::None
            }
            Action::Down => {
                self.move_system(1, systems);
                Effect::None
            }
            Action::L1 => {
                self.move_system_page(-1, systems);
                Effect::None
            }
            Action::R1 => {
                self.move_system_page(1, systems);
                Effect::None
            }
            Action::Confirm => {
                if catalog.game_count(self.system_sel) == 0 {
                    self.toast("No games in this system", now, Duration::from_secs(2));
                    return Effect::None;
                }
                // Moving between systems already resets the game cursor, so
                // re-entering the same system keeps the highlighted game.
                self.route = Route::Games;
                Effect::Route(Route::Games)
            }
            Action::Menu | Action::Start | Action::Select => {
                self.overlay = Overlay::Menu;
                self.menu_sel = MENU_RESUME;
                Effect::None
            }
            Action::Quit => Effect::Quit,
            _ => Effect::None,
        }
    }

    fn handle_games(&mut self, action: Action, catalog: &Catalog) -> Effect {
        let games = catalog.game_count(self.system_sel);
        match action {
            Action::Up => {
                self.move_game(-1, games);
                Effect::None
            }
            Action::Down => {
                self.move_game(1, games);
                Effect::None
            }
            Action::L1 => {
                self.move_game_page(-1, games);
                Effect::None
            }
            Action::R1 => {
                self.move_game_page(1, games);
                Effect::None
            }
            Action::Confirm => {
                if self.selected_game(catalog).is_some() {
                    Effect::Launch
                } else {
                    Effect::None
                }
            }
            Action::Back => {
                self.route = Route::Systems;
                Effect::Route(Route::Systems)
            }
            Action::Menu | Action::Start | Action::Select => {
                self.overlay = Overlay::Menu;
                self.menu_sel = MENU_RESUME;
                Effect::None
            }
            Action::Quit => Effect::Quit,
            _ => Effect::None,
        }
    }

    fn move_system(&mut self, delta: i32, count: usize) {
        if count == 0 {
            return;
        }
        self.system_sel = wrap(self.system_sel, delta, count);
        self.game_sel = 0;
        self.game_scroll = 0;
    }

    fn move_system_page(&mut self, delta: i32, count: usize) {
        if count == 0 {
            return;
        }
        let page = self.system_page.max(1) as i32;
        let next = self.system_sel as i32 + delta * page;
        self.system_sel = next.clamp(0, count as i32 - 1) as usize;
        self.game_sel = 0;
        self.game_scroll = 0;
    }

    fn move_game(&mut self, delta: i32, count: usize) {
        if count == 0 {
            return;
        }
        self.game_sel = wrap(self.game_sel, delta, count);
    }

    fn move_game_page(&mut self, delta: i32, count: usize) {
        if count == 0 {
            return;
        }
        let page = self.game_page.max(1) as i32;
        let next = self.game_sel as i32 + delta * page;
        self.game_sel = next.clamp(0, count as i32 - 1) as usize;
    }

    /// Clamp selection and scroll offsets for the visible row counts.
    ///
    /// Called by the app after the layout is known and before rendering. It
    /// also publishes the page size used by the L/R shortcuts.
    pub fn ensure_visible(&mut self, system_rows: usize, game_rows: usize, catalog: &Catalog) {
        self.system_page = system_rows.max(1);
        self.game_page = game_rows.max(1);
        if catalog.systems.is_empty() {
            self.system_sel = 0;
            self.system_scroll = 0;
            self.game_sel = 0;
            self.game_scroll = 0;
            return;
        }
        self.system_sel = self.system_sel.min(catalog.systems.len() - 1);
        self.system_scroll = scroll_to(self.system_sel, self.system_scroll, system_rows);

        let games = catalog.game_count(self.system_sel);
        if games == 0 {
            self.game_sel = 0;
            self.game_scroll = 0;
        } else {
            self.game_sel = self.game_sel.min(games - 1);
            self.game_scroll = scroll_to(self.game_sel, self.game_scroll, game_rows);
        }
    }

    pub fn toast(&mut self, text: impl Into<String>, now: Instant, duration: Duration) {
        self.toast = Some(Toast {
            text: text.into(),
            until: now + duration,
        });
        self.dirty = true;
    }

    pub fn active_toast(&self, now: Instant) -> Option<&str> {
        self.toast
            .as_ref()
            .filter(|t| t.until > now)
            .map(|t| t.text.as_str())
    }

    pub fn tick(&mut self, now: Instant) {
        if let Some(toast) = &self.toast {
            if toast.until <= now {
                self.toast = None;
                self.dirty = true;
            }
        }
    }

    pub fn block_input_for(&mut self, now: Instant, duration: Duration) {
        self.launch_block_until = Some(now + duration);
    }

    pub fn input_blocked(&self, now: Instant) -> bool {
        self.launch_block_until
            .map(|until| now < until)
            .unwrap_or(false)
    }
}

fn wrap(current: usize, delta: i32, count: usize) -> usize {
    if count == 0 {
        return 0;
    }
    if delta < 0 {
        if current == 0 {
            count - 1
        } else {
            current - 1
        }
    } else if current + 1 >= count {
        0
    } else {
        current + 1
    }
}

fn scroll_to(selected: usize, scroll: usize, rows: usize) -> usize {
    if rows == 0 {
        return 0;
    }
    if selected < scroll {
        selected
    } else if selected >= scroll + rows {
        selected + 1 - rows
    } else {
        scroll
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Game;
    use std::path::PathBuf;

    fn catalog() -> Catalog {
        let mut catalog = Catalog::default();
        for (name, tag, games) in [
            ("Nintendo (NES)", "NES", 3),
            ("Super Nintendo (SNES)", "SNES", 2),
            ("Game Boy (GB)", "GB", 0),
        ] {
            catalog.systems.push(System {
                name: name.into(),
                tag: tag.into(),
                dir: PathBuf::from(name),
                games: (0..games)
                    .map(|i| Game {
                        name: format!("Game {i}"),
                        path: PathBuf::from(format!("{name}/Game {i}.rom")),
                    })
                    .collect(),
            });
        }
        catalog
    }

    #[test]
    fn confirm_on_system_opens_games_screen() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        assert_eq!(state.route, Route::Systems);
        assert_eq!(
            state.handle(Action::Confirm, &catalog, now),
            Effect::Route(Route::Games)
        );
        assert_eq!(state.route, Route::Games);
        assert_eq!(state.handle(Action::Confirm, &catalog, now), Effect::Launch);
    }

    #[test]
    fn start_opens_menu_on_systems_screen() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        assert_eq!(state.handle(Action::Start, &catalog, now), Effect::None);
        assert_eq!(state.overlay, Overlay::Menu);
        assert_eq!(state.route, Route::Systems);
    }

    #[test]
    fn systems_to_games_and_back_preserves_selection() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.handle(Action::Up, &catalog, now);
        assert_eq!(state.system_sel, 2);
        state.handle(Action::Up, &catalog, now);
        assert_eq!(state.system_sel, 1);

        state.handle(Action::Confirm, &catalog, now);
        assert_eq!(state.route, Route::Games);
        assert_eq!(state.game_sel, 0);
        state.handle(Action::Down, &catalog, now);
        assert_eq!(state.game_sel, 1);

        assert_eq!(
            state.handle(Action::Back, &catalog, now),
            Effect::Route(Route::Systems)
        );
        assert_eq!(state.route, Route::Systems);
        assert_eq!(state.system_sel, 1);

        state.handle(Action::Confirm, &catalog, now);
        assert_eq!(state.route, Route::Games);
        assert_eq!(state.game_sel, 1);
    }

    #[test]
    fn menu_returns_to_the_screen_that_opened_it() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.handle(Action::Confirm, &catalog, now);
        assert_eq!(state.route, Route::Games);
        state.handle(Action::Menu, &catalog, now);
        assert_eq!(state.overlay, Overlay::Menu);
        state.handle(Action::Down, &catalog, now);
        assert_eq!(
            state.handle(Action::Confirm, &catalog, now),
            Effect::Route(Route::Settings)
        );
        assert_eq!(state.settings_return, Route::Games);
        assert_eq!(
            state.handle(Action::Back, &catalog, now),
            Effect::Route(Route::Games)
        );
        assert_eq!(state.route, Route::Games);
    }

    #[test]
    fn menu_offers_resume_settings_reset_and_power_off() {
        assert_eq!(MENU_ITEMS, 4);
        assert_eq!(MENU_RESUME, 0);
        assert_eq!(MENU_SETTINGS, 1);
        assert_eq!(MENU_RESET, 2);
        assert_eq!(MENU_POWER_OFF, 3);

        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.handle(Action::Menu, &catalog, now);
        assert_eq!(state.overlay, Overlay::Menu);

        state.handle(Action::Down, &catalog, now);
        state.handle(Action::Down, &catalog, now);
        assert_eq!(state.menu_sel, MENU_RESET);
        assert_eq!(state.handle(Action::Confirm, &catalog, now), Effect::Reset);

        state.overlay = Overlay::Menu;
        state.menu_sel = MENU_RESUME;
        state.handle(Action::Down, &catalog, now);
        state.handle(Action::Down, &catalog, now);
        state.handle(Action::Down, &catalog, now);
        assert_eq!(state.menu_sel, MENU_POWER_OFF);
        assert_eq!(
            state.handle(Action::Confirm, &catalog, now),
            Effect::PowerOff
        );

        // Wrapping keeps the four-option cursor inside the menu.
        state.overlay = Overlay::Menu;
        state.menu_sel = MENU_POWER_OFF;
        state.handle(Action::Down, &catalog, now);
        assert_eq!(state.menu_sel, MENU_RESUME);
        assert_eq!(state.handle(Action::Confirm, &catalog, now), Effect::None);
        assert_eq!(state.overlay, Overlay::None);
    }

    #[test]
    fn empty_system_does_not_open_games_screen() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.system_sel = 2;
        assert_eq!(state.handle(Action::Confirm, &catalog, now), Effect::None);
        assert_eq!(state.route, Route::Systems);
    }

    #[test]
    fn scrolling_follows_selection() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.route = Route::Games;
        state.handle(Action::Down, &catalog, now);
        state.handle(Action::Down, &catalog, now);
        state.ensure_visible(10, 2, &catalog);
        assert_eq!(state.game_sel, 2);
        assert_eq!(state.game_scroll, 1);
    }

    #[test]
    fn shoulder_buttons_page_through_games() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.system_sel = 0;
        state.ensure_visible(10, 2, &catalog);
        state.handle(Action::Confirm, &catalog, now);
        state.handle(Action::R1, &catalog, now);
        assert_eq!(state.game_sel, 2);
        state.handle(Action::L1, &catalog, now);
        assert_eq!(state.game_sel, 0);
    }

    #[test]
    fn navigation_is_restored_after_a_launch() {
        let catalog = catalog();
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.system_sel = 1;
        state.handle(Action::Confirm, &catalog, now);
        state.handle(Action::Down, &catalog, now);
        let saved = state.navigation();
        assert_eq!(saved.route, Route::Games);
        assert_eq!(saved.system_sel, 1);
        assert_eq!(saved.game_sel, 1);

        let mut fresh = AppState::new(PlatformSnapshot::mock());
        fresh.restore(saved, &catalog);
        assert_eq!(fresh.route, Route::Games);
        assert_eq!(fresh.system_sel, 1);
        assert_eq!(fresh.game_sel, 1);
        assert_eq!(fresh.selected_game(&catalog).unwrap().name, "Game 1");
    }

    #[test]
    fn restored_navigation_is_clamped_to_the_catalog() {
        let catalog = catalog();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.restore(
            Navigation {
                route: Route::Games,
                system_sel: 99,
                game_sel: 99,
            },
            &catalog,
        );
        assert_eq!(state.system_sel, 2);
        assert_eq!(state.game_sel, 0);
        assert_eq!(state.route, Route::Systems);
    }

    #[test]
    fn navigation_round_trips_through_toml() {
        let dir = std::env::temp_dir().join(format!("start-ui-nav-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let nav = Navigation {
            route: Route::Games,
            system_sel: 3,
            game_sel: 7,
        };
        nav.save(&dir).unwrap();
        assert_eq!(Navigation::load(&dir), Some(nav));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn toast_expires_on_tick() {
        let now = Instant::now();
        let mut state = AppState::new(PlatformSnapshot::mock());
        state.toast("hello", now, Duration::from_millis(10));
        assert_eq!(state.active_toast(now), Some("hello"));
        state.tick(now + Duration::from_millis(11));
        assert_eq!(state.active_toast(now + Duration::from_millis(11)), None);
    }
}
