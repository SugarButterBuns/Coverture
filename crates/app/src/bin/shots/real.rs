//! Real mode (`--real`): the binding layer on the real core over a generated test library.
//! Every step goes through the UI contract callbacks (what a tap would invoke), so these
//! screenshots exercise `coverture::ui` end to end.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use coverture::shell::{ShellPlatform, set_music_folder};
use coverture::ui::{LockscreenUi, MainUi, UiOptions};
use coverture::*;
use coverture_core::desktop::DesktopPlatform;
use coverture_core::runtime::AppRuntime;
use playback::NullSink;
use slint::platform::WindowEvent;
use slint::platform::software_renderer::MinimalSoftwareWindow;
use slint::{ComponentHandle, Model, PhysicalSize};

use super::mock::Shooter;

const W: f32 = 412.0;
const H: f32 = 915.0;
const SCALE: f32 = 2.625;

/// Pump the event loop until `cond` holds (real threads do the work: sleep a little).
fn wait(sh: &Shooter, what: &str, timeout: Duration, mut cond: impl FnMut() -> bool) {
    let start = Instant::now();
    while !cond() {
        if start.elapsed() > timeout {
            eprintln!("warning: timed out waiting for {what}");
            return;
        }
        sh.advance(16);
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// Let pending syncs, cover loads and animations finish.
fn settle(sh: &Shooter, ui: &MainUi) {
    sh.advance(100);
    wait(sh, "covers", Duration::from_secs(20), || ui.covers_idle());
    sh.advance(100);
    ui.flush();
}

fn prerender(win: &MinimalSoftwareWindow, size: PhysicalSize) {
    win.request_redraw();
    let mut buf = vec![slint::Rgb8Pixel::new(0, 0, 0); (size.width * size.height) as usize];
    win.draw_if_needed(|r| {
        r.render(&mut buf, size.width as usize);
    });
}

fn find_row(rows: &slint::ModelRc<ListRow>, title: &str) -> Option<ListRow> {
    (0..rows.row_count()).filter_map(|i| rows.row_data(i)).find(|r| r.title == title)
}

pub(crate) fn run(sh: &Shooter, window: &Rc<RefCell<Option<Rc<MinimalSoftwareWindow>>>>) {
    let root = std::env::temp_dir().join("coverture-shots-real");
    let _ = std::fs::remove_dir_all(&root);
    let (music, data) = (root.join("music"), root.join("data"));
    std::fs::create_dir_all(&data).unwrap();
    let n = coverture::testlib::write(&music).expect("writing the test library");
    println!("test library: {n} songs in {}", music.display());

    let desktop = DesktopPlatform::new(&data).with_sink(|| Box::new(NullSink::realtime(1.0, Duration::from_millis(20))));
    let platform = Arc::new(ShellPlatform::new(desktop, "en"));
    *platform.export_dir.lock().unwrap() = Some(music.clone());
    let rt = AppRuntime::new(platform.clone()).expect("runtime");
    set_music_folder(&rt, &music);

    let ui = MainUi::with_options(&rt, UiOptions { locale: Some("en".into()), ..Default::default() }).unwrap();
    let w = ui.window();
    let win = window.borrow().clone().unwrap();
    let size = PhysicalSize::new((W * SCALE).round() as u32, (H * SCALE).round() as u32);
    win.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: SCALE });
    w.window().set_size(size);
    w.show().unwrap();
    w.global::<Theme>().set_reduce_motion(true);
    ui.set_insets(24.0, 16.0, 0.0, 0.0, 0.0);
    let shot = |name: &str| {
        // Rows (and their cover requests) are built when the list renders: draw once, let
        // the covers arrive, then take the picture.
        settle(sh, &ui);
        prerender(&win, size);
        settle(sh, &ui);
        sh.shoot(&win, size, &format!("real_{name}"));
    };
    // What the UI does on a scrim tap / cancel: hide the dialog, then report it.
    let dismiss = || {
        w.global::<Nav>().set_dialog(DialogKind::None);
        w.global::<Nav>().invoke_dismiss_dialog();
    };

    rt.start();
    wait(sh, "library", Duration::from_secs(60), || rt.library().is_some_and(|l| l.songs().len() == n));
    let hs = w.global::<HomeState>();
    wait(sh, "song rows", Duration::from_secs(10), || hs.get_songs().row_count() == n);
    shot("01_home_songs");

    for (i, name) in ["02_home_albums", "03_home_artists", "04_home_genres", "05_home_playlists"].iter().enumerate() {
        hs.set_current_tab(i as i32 + 1);
        hs.invoke_tab_selected(i as i32 + 1);
        shot(name);
    }

    // ---- Album detail (multi-disc) and playback from it
    hs.set_current_tab(1);
    hs.invoke_tab_selected(1);
    settle(sh, &ui);
    if let Some(r) = find_row(&hs.get_albums(), "Steam & Brass") {
        hs.invoke_item_clicked(ListId::HomeAlbums, r.id);
        shot("10_detail_album_discs");
    }
    let ds = w.global::<DetailState>();
    let rows = ds.get_rows();
    if let Some(r) = (0..rows.row_count()).filter_map(|i| rows.row_data(i)).find(|r| r.kind == RowKind::AlbumSong) {
        ds.invoke_item_clicked(r.id);
        wait(sh, "playback", Duration::from_secs(5), || rt.playback().current_song().is_some());
        sh.advance(1500);
        shot("11_detail_album_playing");
    }
    w.global::<Nav>().invoke_back();
    if let Some(r) = find_row(&hs.get_albums(), "Summer Mix 2023") {
        hs.invoke_item_clicked(ListId::HomeAlbums, r.id);
        shot("12_detail_compilation");
        w.global::<Nav>().invoke_back();
    }
    hs.set_current_tab(2);
    hs.invoke_tab_selected(2);
    settle(sh, &ui);
    if let Some(r) = find_row(&hs.get_artists(), "Aurora Fields") {
        hs.invoke_item_clicked(ListId::HomeArtists, r.id);
        shot("13_detail_artist");
        w.global::<Nav>().invoke_back();
    }
    hs.set_current_tab(3);
    hs.invoke_tab_selected(3);
    settle(sh, &ui);
    if let Some(r) = hs.get_genres().row_data(0) {
        hs.invoke_item_clicked(ListId::HomeGenres, r.id);
        shot("14_detail_genre");
        w.global::<Nav>().invoke_back();
    }
    hs.set_current_tab(0);
    hs.invoke_tab_selected(0);
    shot("15_home_playing");

    // ---- Playback panel and queue
    let nav = w.global::<Nav>();
    nav.set_sheet_expansion(1.0);
    shot("20_playback_panel");
    let ps = w.global::<PlaybackState>();
    ps.invoke_toggle_shuffle();
    ps.invoke_toggle_repeat();
    shot("21_playback_shuffle_repeat");
    ps.invoke_toggle_shuffle();
    ps.invoke_toggle_repeat();
    ps.invoke_toggle_repeat();
    ps.invoke_next();
    ps.invoke_play_pause();
    shot("22_playback_next_paused");
    nav.set_queue_expansion(1.0);
    shot("23_queue");
    let qs = w.global::<QueueState>();
    qs.invoke_move_row(2, 4);
    shot("24_queue_moved");
    nav.set_queue_expansion(0.0);
    ps.invoke_open_menu();
    shot("25_playback_menu");
    dismiss();
    nav.set_sheet_expansion(0.0);
    settle(sh, &ui);

    // ---- Search
    nav.invoke_navigate(Screen::Search);
    let ss = w.global::<SearchState>();
    ss.invoke_query_changed("night".into());
    wait(sh, "search results", Duration::from_secs(5), || ss.get_rows().row_count() > 0);
    shot("30_search");
    ss.invoke_filter_changed(SearchFilter::Albums);
    sh.advance(300);
    shot("31_search_albums");
    nav.invoke_back();
    settle(sh, &ui);

    // ---- Menus, playlists
    if let Some(r) = find_row(&hs.get_songs(), "Polar Drift") {
        hs.invoke_item_menu(ListId::HomeSongs, r.id);
        shot("40_menu_song");
        w.global::<MenuState>().invoke_action("playlist_add".into());
        shot("41_add_to_playlist");
        w.global::<PlaylistDialogState>().invoke_new_playlist();
        shot("42_new_playlist");
        w.global::<PlaylistDialogState>().invoke_name_edited("Road Trip".into());
        w.global::<PlaylistDialogState>().invoke_confirm_name("Road Trip".into());
        wait(sh, "playlist", Duration::from_secs(5), || rt.library().is_some_and(|l| !l.playlists().is_empty()));
        shot("43_playlist_created");
    }
    // Add two more songs to the playlist through a multi-selection.
    for title in ["Skyline", "Prism"] {
        if let Some(r) = find_row(&hs.get_songs(), title) {
            hs.invoke_item_long_pressed(ListId::HomeSongs, r.id);
        }
    }
    shot("44_selection");
    w.global::<Selection>().invoke_add_to_playlist();
    settle(sh, &ui);
    let choices = w.global::<PlaylistDialogState>().get_choices();
    if let Some(c) = (0..choices.row_count()).filter_map(|i| choices.row_data(i)).find(|c| c.title == "Road Trip") {
        w.global::<PlaylistDialogState>().invoke_choose(c.id);
    }
    sh.advance(500);
    hs.set_current_tab(4);
    hs.invoke_tab_selected(4);
    shot("45_home_playlists");
    if let Some(r) = find_row(&hs.get_playlists(), "Road Trip") {
        hs.invoke_item_clicked(ListId::HomePlaylists, r.id);
        shot("46_detail_playlist");
        ds.invoke_header_edit();
        shot("47_playlist_editing");
        ds.invoke_move_row(1, 3);
        ds.invoke_save_edit();
        shot("48_playlist_edited");
        ds.invoke_menu_action("menu".into());
        shot("49_playlist_menu");
        w.global::<MenuState>().invoke_action("rename".into());
        shot("50_rename_playlist");
        dismiss();
        nav.invoke_back();
    }
    hs.set_current_tab(0);
    hs.invoke_tab_selected(0);
    hs.invoke_sort();
    shot("51_sort");
    dismiss();

    // ---- Settings: theme, accent, locale
    nav.invoke_navigate(Screen::Settings);
    shot("60_settings_root");
    nav.invoke_navigate(Screen::SettingsUi);
    shot("61_settings_ui");
    let set = w.global::<SettingsState>();
    set.invoke_int_changed("KEY_THEME2".into(), 2);
    shot("62_settings_ui_dark");
    set.invoke_int_changed("auxio_accent2".into(), 1);
    shot("63_settings_ui_accent");
    nav.invoke_navigate(Screen::SettingsMusic);
    shot("64_settings_music");
    set.invoke_preference_clicked("auxio_music_dirs".into());
    shot("65_locations");
    dismiss();
    nav.invoke_navigate(Screen::About);
    shot("66_about");
    nav.invoke_back();
    nav.invoke_back();
    nav.invoke_back();
    nav.invoke_back();
    shot("67_home_dark_accent");
    ui.set_locale("de");
    shot("68_home_de");
    nav.invoke_navigate(Screen::Settings);
    shot("69_settings_de");
    nav.invoke_back();
    ui.set_locale("en");
    set.invoke_int_changed("KEY_THEME2".into(), 1);
    shot("70_home_light");

    // ---- Lockscreen
    let lock = LockscreenUi::new(&rt).unwrap();
    let lwin = window.borrow().clone().unwrap();
    lwin.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: SCALE });
    lock.window().window().set_size(size);
    lock.window().show().unwrap();
    lock.window().global::<Theme>().set_reduce_motion(true);
    support::apply_insets(lock.window(), 24.0, 16.0, 0.0, 0.0, 0.0);
    lock.set_clock(|| ("12:34".into(), "Thu, Dec 17".into()));
    ps.invoke_play_pause();
    sh.advance(200);
    settle(sh, &ui);
    lock.flush();
    sh.advance(200);
    settle(sh, &ui);
    lock.flush();
    sh.shoot(&lwin, size, "real_80_lockscreen");
    lock.window().hide().unwrap();

    rt.shutdown();
}
