//! Touch gestures on the whole main window, with the mock library: what a finger does on the
//! mini player must never reach the songs behind it.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use coverture::headless::Headless;
use coverture::mock::MockApp;
use coverture::*;
use coverture_ui::{PhysicalSize, Point, PointerKind, TouchPhase, WindowEvent};

const W: f32 = 412.0;
const H: f32 = 915.0;
/// The system's navigation bar.
const BOTTOM: f32 = 24.0;

struct App {
    platform: Rc<Headless>,
    ui: AppWindow,
    mock: Rc<MockApp>,
    /// Taps, long presses and menus that got to a list.
    hits: Rc<Cell<usize>>,
}

fn app(playing: bool) -> App {
    let platform = Headless::install(true);
    let ui = AppWindow::new().unwrap();
    ui.window().set_scale_factor(2.0);
    ui.window().set_size(PhysicalSize::new((W * 2.0) as u32, (H * 2.0) as u32));
    ui.show().unwrap();
    ui.global::<Theme>().set_reduce_motion(true);
    support::apply_insets(&ui, 32.0, BOTTOM, 0.0, 0.0, 0.0);
    let mock = MockApp::new(&ui, 300);
    if playing {
        mock.demo_playback(true);
    }
    let hits = Rc::new(Cell::new(0));
    let hs = ui.global::<HomeState>();
    let h = hits.clone();
    hs.on_item_clicked(move |_, _| h.set(h.get() + 1));
    let h = hits.clone();
    hs.on_item_long_pressed(move |_, _| h.set(h.get() + 1));
    let h = hits.clone();
    hs.on_item_menu(move |_, _| h.set(h.get() + 1));
    platform.advance(200);
    App { platform, ui, mock, hits }
}

impl App {
    fn touch(&self, phase: TouchPhase, x: f32, y: f32) {
        let time = coverture_ui::now();
        self.ui.window().dispatch(WindowEvent::Pointer { kind: PointerKind::Touch(0), phase, pos: Point { x, y }, time });
    }
    /// One finger from `from` by `(dx, dy)` in `ms`.
    fn swipe(&self, from: (f32, f32), (dx, dy): (f32, f32), ms: u64) {
        self.touch(TouchPhase::Down, from.0, from.1);
        let steps = (ms / 16).max(1);
        for i in 1..=steps {
            self.platform.advance(16);
            let k = i as f32 / steps as f32;
            self.touch(TouchPhase::Move, from.0 + dx * k, from.1 + dy * k);
        }
        self.touch(TouchPhase::Up, from.0 + dx, from.1 + dy);
        self.platform.advance(120);
    }
    fn open(&self) -> bool {
        self.ui.global::<Nav>().get_sheet_expansion() == 1.0
    }
    fn close(&self) {
        self.ui.invoke_collapse_sheet();
        self.platform.advance(32);
        assert_eq!(self.ui.global::<Nav>().get_sheet_expansion(), 0.0);
    }
}

/// The bug of 2.0: a swipe up from the mini player could play a song hidden behind it.
#[test]
fn swiping_the_mini_player_never_plays_a_hidden_song() {
    let a = app(true);
    let title = a.ui.global::<PlaybackState>().get_title();
    let mut wrong = Vec::new();
    let mut n = 0;
    for x in [4.0, 40.0, 120.0, 206.0, 300.0, 340.0, 385.0, 408.0] {
        // From the first pixel of the bar to the last one of the screen.
        for y in [829.0, 840.0, 860.0, 880.0, 888.0, 892.0, 900.0, 908.0, 914.0] {
            for dy in [-6.0, -12.0, -30.0, -90.0, -200.0, -500.0] {
                for ms in [32, 120, 400] {
                    n += 1;
                    a.swipe((x, y), (0.0, dy), ms);
                    let flick = -dy >= 30.0 && -dy / ms as f32 * 1000.0 > 500.0;
                    let must_open = dy <= -200.0 || flick;
                    let song = a.ui.global::<PlaybackState>().get_title();
                    // Up to 8 px is a tap, which the bar's buttons answer.
                    let button = dy > -8.0 && x > 308.0;
                    if a.hits.replace(0) > 0 || (song != title && !button) || (must_open && !a.open()) {
                        wrong.push(format!("({x}, {y}) by {dy} in {ms} ms: song {song}, open {}", a.open()));
                    }
                    if song != title {
                        a.mock.demo_playback(true);
                    }
                    a.close();
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} of {n} gestures went wrong:\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn taps_below_the_bar_open_the_player() {
    let a = app(true);
    for y in [835.0, 885.0, 900.0, 912.0] {
        a.swipe((150.0, y), (0.0, 0.0), 32);
        assert!(a.open(), "tap at {y}");
        a.close();
    }
    assert_eq!(a.hits.get(), 0);
}

#[test]
fn the_open_player_closes_and_covers_everything() {
    let a = app(true);
    for (x, y) in [(200.0, 60.0), (200.0, 300.0), (30.0, 620.0), (200.0, 880.0)] {
        a.ui.invoke_expand_sheet();
        a.platform.advance(32);
        a.swipe((x, y), (0.0, 0.0), 32);
        a.ui.invoke_collapse_sheet();
        a.ui.invoke_expand_sheet();
        a.platform.advance(32);
        assert!(a.open());
        if y < 700.0 {
            a.swipe((x, y), (0.0, 280.0), 100);
            assert!(!a.open(), "swipe down from ({x}, {y})");
        }
    }
    assert_eq!(a.hits.get(), 0);
}

#[test]
fn the_list_still_works_beside_the_player() {
    for playing in [false, true] {
        std::thread::spawn(move || {
            let a = app(playing);
            // The last row above the bar answers taps, and a swipe there scrolls.
            a.swipe((200.0, 800.0), (0.0, 0.0), 32);
            assert_eq!(a.hits.replace(0), 1, "playing: {playing}");
            a.swipe((200.0, 800.0), (0.0, -300.0), 100);
            assert_eq!(a.hits.get(), 0);
            assert!(!a.open());
        })
        .join()
        .unwrap();
    }
}

/// Swiping sideways over the lists changes the tab, and never opens an item.
#[test]
fn swiping_between_tabs() {
    let a = app(true);
    let tab = || a.ui.global::<HomeState>().get_current_tab();
    a.swipe((350.0, 500.0), (-250.0, 5.0), 100);
    a.platform.advance(300);
    assert_eq!(tab(), 1);
    a.swipe((60.0, 500.0), (250.0, 5.0), 100);
    a.platform.advance(300);
    assert_eq!(tab(), 0);
    a.swipe((60.0, 500.0), (40.0, 0.0), 300);
    assert_eq!((tab(), a.hits.get()), (0, 0));
}

/// With a single tab there is nothing to swipe to; 2.0 then played the song under the finger.
#[test]
fn swiping_sideways_with_one_tab_plays_nothing() {
    let a = app(true);
    a.ui.global::<HomeState>().set_tabs([HomeTabKind::Songs].into());
    a.platform.advance(200);
    for (x, dx) in [(350.0, -290.0), (60.0, 290.0), (200.0, 60.0), (200.0, -40.0)] {
        for ms in [48, 200] {
            a.swipe((x, 500.0), (dx, 0.0), ms);
            assert_eq!(a.hits.get(), 0, "{dx} from {x} in {ms} ms");
        }
    }
    a.swipe((200.0, 500.0), (0.0, 0.0), 32);
    assert_eq!(a.hits.get(), 1);
}

#[test]
fn the_message_bar_hides_nothing_for_long() {
    let a = app(true);
    a.mock.snackbar("lng_playlist_created");
    a.platform.advance(100);
    a.swipe((30.0, 715.0), (0.0, 0.0), 32);
    assert_eq!(a.hits.get(), 0, "a tap on the message is not one on the song behind it");
    a.platform.advance(Duration::from_secs(8).as_millis() as u64);
    a.swipe((30.0, 715.0), (0.0, 0.0), 32);
    assert_eq!(a.hits.get(), 1);
}

/// The page behind the open player is not drawn. It must still be as it was when the player closes.
#[test]
fn the_player_leaves_the_page_behind_it_alone() {
    let a = app(false);
    let peek = || {
        a.ui.invoke_expand_sheet();
        a.platform.advance(64);
        assert!(a.open());
        a.close();
        a.platform.advance(400);
    };
    a.mock.demo_playback(false);
    let above_the_bar = || {
        a.ui.window().request_redraw();
        a.platform.advance(3000);
        let px = coverture_ui::render::soft::SoftRenderer::new().render(&a.ui.window().build()).to_vec();
        px[..(W * 2.0) as usize * 1500 * 4].to_vec()
    };
    a.mock.navigate(Screen::About, None);
    a.platform.advance(400);
    let top = above_the_bar();
    a.swipe((200.0, 700.0), (0.0, -400.0), 200);
    let scrolled = above_the_bar();
    assert!(top != scrolled, "the page scrolls");
    peek();
    assert!(above_the_bar() == scrolled, "the page went back to its top");

    a.mock.navigate(Screen::Search, None);
    a.platform.advance(400);
    assert!(a.platform.keyboard.get(), "a new search starts with the keyboard");
    peek();
    assert!(!a.platform.keyboard.get(), "the keyboard came back by itself");
}

/// The colour at a point of the window (in logical pixels).
fn pixel(a: &App, x: f32, y: f32) -> [u8; 3] {
    let w = (W * 2.0) as usize;
    a.ui.window().request_redraw();
    a.platform.advance(400);
    let mut renderer = coverture_ui::render::soft::SoftRenderer::new();
    let px = renderer.render(&a.ui.window().build());
    let i = ((y * 2.0) as usize * w + (x * 2.0) as usize) * 4;
    [px[i], px[i + 1], px[i + 2]]
}

/// In the OLED theme the player is black (its pixels are off), in the others it stands out.
#[test]
fn the_player_is_black_in_the_oled_theme() {
    let a = app(true);
    // Below the bar; in the open player beside the title; on the queue's handle.
    let (bar, player, queue) = ((206.0, 911.0), (3.0, 500.0), (100.0, 880.0));
    let look = |choice: i32| {
        a.mock.set_theme(|t| t.set_choice(choice));
        a.close();
        let closed = pixel(&a, bar.0, bar.1);
        a.ui.invoke_expand_sheet();
        let open = [pixel(&a, player.0, player.1), pixel(&a, queue.0, queue.1)];
        [closed, open[0], open[1]]
    };
    assert_eq!(look(3), [[0; 3]; 3], "OLED");
    for (name, choice) in [("light", 1), ("dark", 2)] {
        assert!(look(choice).iter().all(|c| *c != [0; 3]), "{name}");
    }
}

/// The phone draws only what a frame changes. Every pixel that differs from the frame before must
/// be in the areas it is told to draw, on all kinds of screens and in the middle of animations.
#[test]
fn frames_change_nothing_outside_their_damage() {
    let a = app(true);
    a.ui.global::<Theme>().set_reduce_motion(false);
    let (frames, partial, area) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)), Rc::new(Cell::new(0.0)));
    let wrong = Rc::new(std::cell::RefCell::new(Vec::new()));
    let w = (W * 2.0) as usize;
    let whole = W * H * 4.0;
    {
        let (frames, partial, area, wrong) = (frames.clone(), partial.clone(), area.clone(), wrong.clone());
        let mut damage = coverture_ui::damage::Damage::default();
        let mut renderer = coverture_ui::render::soft::SoftRenderer::new();
        let mut last: Vec<u8> = Vec::new();
        *a.platform.on_frame.borrow_mut() = Some(Box::new(move |scene| {
            frames.set(frames.get() + 1);
            let repaint = damage.next(&scene, 1);
            let px = renderer.render(&scene).to_vec();
            let areas = repaint.map(|r| r.areas).unwrap_or_default();
            let size: f32 = areas.iter().map(|r| r.w * r.h).sum();
            area.set(area.get() + size);
            partial.set(partial.get() + usize::from(size < whole));
            if last.len() == px.len() {
                let outside = (0..px.len() / 4).filter(|i| px[i * 4..i * 4 + 4] != last[i * 4..i * 4 + 4]).find(|i| {
                    let (x, y) = ((i % w) as f32, (i / w) as f32);
                    !areas.iter().any(|r| x >= r.x && x < r.right() && y >= r.y && y < r.bottom())
                });
                if let Some(i) = outside {
                    wrong.borrow_mut().push(format!("frame {}: pixel ({}, {}), areas {areas:?}", frames.get(), i % w, i / w));
                }
            }
            last = px;
        }));
    }
    let look = |ms| a.platform.advance(ms);
    // The open player, where only the wave and the time move.
    a.ui.invoke_expand_sheet();
    look(640);
    let (standing, before) = (frames.get(), area.get());
    look(640);
    let share = (area.get() - before) / ((frames.get() - standing) as f32 * whole);
    a.ui.invoke_collapse_sheet();
    look(640);
    a.swipe((200.0, 700.0), (0.0, -300.0), 96);
    a.swipe((350.0, 500.0), (-250.0, 5.0), 96);
    a.mock.snackbar("lng_playlist_created");
    look(160);
    a.swipe((150.0, 860.0), (0.0, -300.0), 96);
    look(320);
    for choice in [1, 3, 2] {
        a.mock.set_theme(|t| t.set_choice(choice));
        look(96);
    }
    a.swipe((200.0, 880.0), (0.0, -500.0), 96);
    look(160);
    a.swipe((200.0, 300.0), (0.0, 500.0), 96);
    a.swipe((200.0, 300.0), (0.0, 500.0), 96);
    look(320);
    let wrong = wrong.borrow();
    assert!(wrong.is_empty(), "{} of {} frames:\n{}", wrong.len(), frames.get(), wrong.join("\n"));
    assert!(partial.get() * 4 > frames.get(), "{} of {} frames were partial", partial.get(), frames.get());
    assert!(share < 0.2, "with only the wave moving, {:.0} % of the window is drawn again", share * 100.0);
}
