//! Guards the "no allocation while drawing" promise.
//!
//! The test binary has a single test so the harness cannot allocate on another
//! thread during the measured frame.

use std::alloc::{GlobalAlloc, Layout as AllocLayout, System};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use start_core::{AppState, Catalog, Game, PlatformSnapshot, Route, System as CoreSystem};
use start_gfx::{Framebuffer, TextRenderer};
use start_ui::{render, Backdrops, Layout as UiLayout};

struct CountingAllocator;

static MEASURING: AtomicBool = AtomicBool::new(false);
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every method forwards to the system allocator and only adds a
// counter when measurement is enabled.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: AllocLayout) -> *mut u8 {
        if MEASURING.load(Ordering::Relaxed) {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        }
        System.alloc(layout)
    }

    unsafe fn alloc_zeroed(&self, layout: AllocLayout) -> *mut u8 {
        if MEASURING.load(Ordering::Relaxed) {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        }
        System.alloc_zeroed(layout)
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: AllocLayout, new_size: usize) -> *mut u8 {
        if MEASURING.load(Ordering::Relaxed) {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        }
        System.realloc(ptr, layout, new_size)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: AllocLayout) {
        System.dealloc(ptr, layout)
    }
}

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

fn demo_catalog() -> Catalog {
    let mut catalog = Catalog::default();
    for (name, tag) in [
        ("Nintendo", "NES"),
        ("Super Nintendo", "SNES"),
        ("Game Boy Advance", "GBA"),
    ] {
        let dir = PathBuf::from(format!("/demo/{tag}"));
        catalog.systems.push(CoreSystem {
            name: name.into(),
            tag: tag.into(),
            dir: dir.clone(),
            games: (0..12)
                .map(|index| Game {
                    name: format!("A fairly long game title number {index} (USA)"),
                    path: dir.join(format!("{index}.rom")),
                })
                .collect(),
        });
    }
    catalog.demo = true;
    catalog
}

#[test]
fn drawing_a_frame_does_not_allocate() {
    let catalog = demo_catalog();
    let text = TextRenderer::embedded().expect("embedded font");
    let mut fb = Framebuffer::new(720, 480);
    let layout = UiLayout::new(720, 480);

    let mut state = AppState::new(PlatformSnapshot::mock());
    state.demo = true;
    state.system_sel = 2;
    state.route = Route::Games;
    state.game_sel = 5;
    state.route = start_core::Route::Menu;
    state.ensure_visible(layout.rows, layout.game_rows, &catalog);

    let now = Instant::now();
    let backdrops = Backdrops::none();

    // Warm up caches and the toast path before measuring.
    render(
        &mut fb, &text, &state, &catalog, &layout, &backdrops, None, false, now,
    );
    state.route = Route::Games;
    render(
        &mut fb, &text, &state, &catalog, &layout, &backdrops, None, false, now,
    );
    state.route = start_core::Route::Menu;

    ALLOCATIONS.store(0, Ordering::SeqCst);
    MEASURING.store(true, Ordering::SeqCst);
    render(
        &mut fb, &text, &state, &catalog, &layout, &backdrops, None, false, now,
    );
    MEASURING.store(false, Ordering::SeqCst);
    let allocations = ALLOCATIONS.load(Ordering::SeqCst);

    assert_eq!(
        allocations, 0,
        "render allocated {allocations} times; keep the draw path allocation-free"
    );
}
