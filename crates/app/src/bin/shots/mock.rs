//! Mock mode: every screen, sheet and dialog with the mock library. Configurations: phone
//! 412x915 dp @2.625 (light + dark), RTL (Arabic), German, tablet 800x1280 dp @2 (also RTL), phone
//! landscape 915x412 dp @2.625. Also the shared headless platform and PNG writer.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, Model, ModelRc, PhysicalSize, Rgb8Pixel, SharedString, VecModel};

use coverture::mock::{Item, MockApp};
use coverture::support::ThemeMode;
use coverture::*;

type Queue = Arc<Mutex<Vec<Box<dyn FnOnce() + Send>>>>;

pub(crate) struct Headless {
    pub(crate) window: Rc<RefCell<Option<Rc<MinimalSoftwareWindow>>>>,
    pub(crate) time: Rc<Cell<Duration>>,
    pub(crate) queue: Queue,
}

/// `invoke_from_event_loop` support: closures are queued and run by `Shooter::advance`.
struct Proxy(Queue);

impl slint::platform::EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> Result<(), slint::EventLoopError> {
        Ok(())
    }
    fn invoke_from_event_loop(&self, event: Box<dyn FnOnce() + Send>) -> Result<(), slint::EventLoopError> {
        self.0.lock().unwrap().push(event);
        Ok(())
    }
}

impl Platform for Headless {
    fn new_event_loop_proxy(&self) -> Option<Box<dyn slint::platform::EventLoopProxy>> {
        Some(Box::new(Proxy(self.queue.clone())))
    }
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        let w = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        *self.window.borrow_mut() = Some(w.clone());
        Ok(w)
    }
    fn duration_since_start(&self) -> Duration {
        self.time.get()
    }
}

pub(crate) struct Shooter {
    pub(crate) out: PathBuf,
    pub(crate) only: Option<String>,
    pub(crate) time: Rc<Cell<Duration>>,
    pub(crate) queue: Queue,
    pub(crate) count: Cell<usize>,
    /// Downscaled copies for contact sheets: (name, w, h, rgb).
    thumbs: RefCell<Vec<(String, u32, u32, Vec<u8>)>>,
}

impl Shooter {
    pub(crate) fn advance(&self, ms: u64) {
        for _ in 0..(ms / 16).max(1) {
            self.time.set(self.time.get() + Duration::from_millis(16));
            self.pump();
            slint::platform::update_timers_and_animations();
        }
    }

    /// Run queued `invoke_from_event_loop` closures.
    pub(crate) fn pump(&self) {
        loop {
            let jobs: Vec<_> = std::mem::take(&mut *self.queue.lock().unwrap());
            if jobs.is_empty() {
                break;
            }
            for j in jobs {
                j();
            }
        }
    }

    pub(crate) fn wanted(&self, name: &str) -> bool {
        self.only.as_ref().map(|o| name.contains(o.as_str())).unwrap_or(true)
    }

    pub(crate) fn shoot(&self, win: &MinimalSoftwareWindow, size: PhysicalSize, name: &str) {
        if !self.wanted(name) {
            return;
        }
        self.advance(400);
        win.request_redraw();
        let (w, h) = (size.width as usize, size.height as usize);
        let mut buf = vec![Rgb8Pixel::new(0, 0, 0); w * h];
        win.draw_if_needed(|r| {
            r.render(&mut buf, w);
        });
        let path = self.out.join(format!("{name}.png"));
        save_png(&path, w as u32, h as u32, &buf);
        self.thumb(name, w as u32, h as u32, &buf);
        self.count.set(self.count.get() + 1);
        println!("{}", path.display());
    }
}

fn save_png(path: &Path, w: u32, h: u32, buf: &[Rgb8Pixel]) {
    let file = std::fs::File::create(path).expect("create png");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().expect("png header");
    let bytes: Vec<u8> = buf.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    writer.write_image_data(&bytes).expect("png data");
}

struct Config {
    tag: &'static str,
    width: f32,
    height: f32,
    scale: f32,
    dark: bool,
    locale: &'static str,
    insets: (f32, f32),
    full: bool,
}

pub(crate) fn real_main() {
    let mut args = std::env::args().skip(1);
    let mut out = PathBuf::from("target/ui-screenshots");
    let mut only = None;
    let mut real = false;
    while let Some(a) = args.next() {
        if a == "--only" {
            only = args.next();
        } else if a == "--real" {
            real = true;
        } else {
            out = PathBuf::from(a);
        }
    }
    std::fs::create_dir_all(&out).expect("create output dir");
    let window = Rc::new(RefCell::new(None));
    let time = Rc::new(Cell::new(Duration::ZERO));
    let queue: Queue = Arc::default();
    slint::platform::set_platform(Box::new(Headless { window: window.clone(), time: time.clone(), queue: queue.clone() }))
        .unwrap();
    let shooter = Shooter { out, only, time, queue, count: Cell::new(0), thumbs: RefCell::default() };
    if real {
        super::real::run(&shooter, &window);
        shooter.write_sheets();
        println!("{} screenshots", shooter.count.get());
        return;
    }

    let configs = [
        Config { tag: "phone-light", width: 412., height: 915., scale: 2.625, dark: false, locale: "", insets: (32., 24.), full: true },
        Config { tag: "phone-dark", width: 412., height: 915., scale: 2.625, dark: true, locale: "", insets: (32., 24.), full: true },
        Config { tag: "phone-rtl-ar", width: 412., height: 915., scale: 2.625, dark: false, locale: "ar", insets: (32., 24.), full: false },
        Config { tag: "phone-de", width: 412., height: 915., scale: 2.625, dark: true, locale: "de-DE", insets: (32., 24.), full: false },
        Config { tag: "tablet", width: 800., height: 1280., scale: 2.0, dark: false, locale: "", insets: (24., 24.), full: false },
        Config { tag: "tablet-rtl-ar", width: 800., height: 1280., scale: 2.0, dark: false, locale: "ar", insets: (24., 24.), full: false },
        Config { tag: "landscape", width: 915., height: 412., scale: 2.625, dark: true, locale: "", insets: (24., 0.), full: false },
    ];
    for cfg in &configs {
        run_config(&shooter, &window, cfg);
    }
    shooter.write_sheets();
    println!("{} screenshots", shooter.count.get());
}

fn run_config(sh: &Shooter, window: &Rc<RefCell<Option<Rc<MinimalSoftwareWindow>>>>, cfg: &Config) {
    let ui = AppWindow::new().unwrap();
    let win = window.borrow().clone().unwrap();
    let size = PhysicalSize::new((cfg.width * cfg.scale).round() as u32, (cfg.height * cfg.scale).round() as u32);
    win.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: cfg.scale });
    ui.window().set_size(size);
    ui.show().unwrap();
    ui.global::<Theme>().set_reduce_motion(true);
    coverture::support::apply_insets(&ui, cfg.insets.0, cfg.insets.1, 0., 0., 0.);
    let app = MockApp::new(&ui, 1500);
    app.set_theme(|t| t.mode = if cfg.dark { ThemeMode::Dark } else { ThemeMode::Light });
    coverture::support::apply_locale(&ui, cfg.locale);
    let t = cfg.tag;
    let shot = |name: &str| sh.shoot(&win, size, &format!("{t}_{name}"));
    let nav = || ui.global::<Nav>();
    let reset = || {
        app.reset_to_home();
        ui.global::<HomeState>().set_current_tab(0);
    };

    // ---- Home
    shot("01_home_songs");
    app.demo_playback(true);
    shot("02_home_songs_playing");
    for (i, name) in ["03_home_albums", "04_home_artists", "05_home_genres", "06_home_playlists"].iter().enumerate() {
        ui.global::<HomeState>().set_current_tab(i as i32 + 1);
        shot(name);
    }
    if cfg.full {
        ui.set_speed_dial_open(true);
        shot("07_home_playlists_speed_dial");
        reset();
        app.select_demo(&[Item::Song(3), Item::Song(5), Item::Song(8)]);
        shot("08_home_selection");
        reset();
        ui.global::<HomeState>().set_indexing(IndexingInfo { state: 1, current: 420, total: 1500, error_key: "".into() });
        shot("09_home_indexing");
        ui.global::<HomeState>().set_indexing(IndexingInfo { state: 2, current: 0, total: 0, error_key: "err_index_failed".into() });
        shot("10_home_index_error");
        ui.global::<HomeState>().set_indexing(IndexingInfo::default());
        // Empty library
        let hs = ui.global::<HomeState>();
        let saved = hs.get_songs();
        hs.set_songs(ModelRc::new(VecModel::<ListRow>::default()));
        hs.set_no_music(true);
        shot("11_home_empty");
        hs.set_songs(saved);
        hs.set_no_music(false);
        app.snackbar("lng_playlist_created");
        shot("12_snackbar");
        ui.global::<Snackbar>().set_serial(0);
    }

    // ---- Search
    reset();
    app.navigate(Screen::Search, None);
    app.set_search("light", SearchFilter::All);
    shot("20_search");
    if cfg.full {
        app.set_search("light", SearchFilter::Albums);
        shot("21_search_filter_albums");
    }

    // ---- Detail
    reset();
    app.show_item(Item::Album(0));
    shot("30_detail_album");
    if cfg.full || cfg.tag == "tablet" {
        reset();
        app.show_item(Item::Artist(0));
        shot("31_detail_artist");
        reset();
        app.show_item(Item::Genre(0));
        shot("32_detail_genre");
        reset();
        let p = app.first_playlist_with_songs();
        app.show_item(Item::Playlist(p));
        shot("33_detail_playlist");
        app.start_edit_playlist(p);
        shot("34_detail_playlist_editing");
        reset();
        // A multi-disc album, if any.
        if let Some(a) = app.ctx.lib.albums.iter().position(|a| !a.discs.is_empty()) {
            app.show_item(Item::Album(a));
            shot("35_detail_album_discs");
        }
    }

    // ---- Playback
    reset();
    nav().set_sheet_expansion(1.0);
    shot("40_playback_panel");
    if cfg.full {
        ui.global::<PlaybackState>().set_playing(false);
        shot("41_playback_panel_paused");
        ui.global::<PlaybackState>().set_playing(true);
        ui.global::<PlaybackState>().set_repeat(RepeatMode::All);
        ui.global::<PlaybackState>().set_shuffled(true);
        shot("42_playback_panel_toggles");
        ui.global::<PlaybackState>().set_repeat(RepeatMode::None);
        ui.global::<PlaybackState>().set_shuffled(false);
    }
    nav().set_queue_expansion(1.0);
    shot("43_queue");
    nav().set_queue_expansion(0.0);
    nav().set_sheet_expansion(0.0);

    if !cfg.full {
        if cfg.tag == "phone-rtl-ar" || cfg.tag == "phone-de" {
            settings_and_dialogs(&ui, &app, &shot, false);
        }
        lockscreen(sh, window, cfg, &app);
        return;
    }
    settings_and_dialogs(&ui, &app, &shot, true);
    lockscreen(sh, window, cfg, &app);
}

fn settings_and_dialogs(ui: &AppWindow, app: &Rc<MockApp>, shot: &dyn Fn(&str), full: bool) {
    let nav = || ui.global::<Nav>();
    let reset = || app.reset_to_home();

    // ---- Settings + about
    reset();
    app.navigate(Screen::Settings, None);
    shot("50_settings_root");
    if !full {
        app.navigate(Screen::SettingsUi, None);
        shot("51_settings_ui");
        reset();
        app.open_dialog_menu_for(Item::Song(0), "song");
        shot("60_menu_song");
        return;
    }
    for (screen, name) in [
        (Screen::SettingsUi, "51_settings_ui"),
        (Screen::SettingsPersonalize, "52_settings_personalize"),
        (Screen::SettingsMusic, "53_settings_content"),
        (Screen::SettingsAudio, "54_settings_audio"),
        (Screen::About, "55_about"),
    ] {
        app.navigate(screen, None);
        shot(name);
    }

    // ---- Sheets and dialogs
    reset();
    app.open_dialog_menu_for(Item::Song(0), "song");
    shot("60_menu_song");
    app.open_dialog_menu_for(Item::Album(1), "album");
    shot("61_menu_album");
    app.open_dialog_menu_for(Item::Playlist(0), "playlist");
    shot("62_menu_playlist");
    nav().set_dialog(DialogKind::None);
    app.open_home_sort();
    shot("63_sort");
    nav().set_dialog(DialogKind::None);
    app.open_playlist_name(None, vec![]);
    shot("64_new_playlist");
    nav().set_dialog(DialogKind::None);
    app.open_delete_playlist_demo(0);
    shot("65_delete_playlist");
    nav().set_dialog(DialogKind::ExportPlaylist);
    shot("66_export_playlist");
    nav().set_dialog(DialogKind::None);
    app.open_add_to_playlist_demo();
    shot("67_add_to_playlist");
    nav().set_dialog(DialogKind::None);
    app.open_artist_picker_demo();
    shot("68_artist_picker");
    nav().set_dialog(DialogKind::None);
    app.open_song_detail(0);
    shot("69_song_properties");
    nav().set_dialog(DialogKind::Accent);
    shot("70_accent");
    let pl = ui.global::<PrefLists>();
    pl.set_key("KEY_THEME2".into());
    pl.set_title_key("set_theme".into());
    pl.set_entries(pl.get_theme());
    pl.set_icons(pl.get_theme_icons());
    pl.set_selected(0);
    nav().set_dialog(DialogKind::IntList);
    shot("71_theme_list");
    pl.set_key("auxio_play_in_parent_with".into());
    pl.set_title_key("set_play_in_parent_with".into());
    pl.set_entries(pl.get_play_in_parent());
    pl.set_icons(ModelRc::new(VecModel::default()));
    nav().set_dialog(DialogKind::IntList);
    shot("72_play_in_parent_list");
    nav().set_dialog(DialogKind::Tabs);
    shot("73_tabs");
    nav().set_dialog(DialogKind::Separators);
    shot("74_separators");
    nav().set_dialog(DialogKind::Locations);
    shot("75_locations");
    nav().set_dialog(DialogKind::PreAmp);
    shot("76_pre_amp");
    nav().set_dialog(DialogKind::ErrorDetails);
    shot("77_error_details");
    let m = ui.global::<MessageState>();
    m.set_title_key("set_lockscreen_player".into());
    m.set_message_key("set_lockscreen_player_permission".into());
    m.set_cancel_key("lbl_cancel".into());
    nav().set_dialog(DialogKind::Message);
    shot("78_message");
    nav().set_dialog(DialogKind::None);
    let _: SharedString = ui.global::<Str>().get_lbl_ok();
    let _ = ui.global::<HomeState>().get_tabs().row_count();
}

fn lockscreen(sh: &Shooter, window: &Rc<RefCell<Option<Rc<MinimalSoftwareWindow>>>>, cfg: &Config, app: &Rc<MockApp>) {
    if cfg.tag.starts_with("tablet") {
        return;
    }
    let lock = LockscreenWindow::new().unwrap();
    let win = window.borrow().clone().unwrap();
    let size = PhysicalSize::new((cfg.width * cfg.scale).round() as u32, (cfg.height * cfg.scale).round() as u32);
    win.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: cfg.scale });
    lock.window().set_size(size);
    lock.show().unwrap();
    lock.global::<Theme>().set_reduce_motion(true);
    coverture::support::apply_insets(&lock, cfg.insets.0, cfg.insets.1, 0., 0., 0.);
    app.fill_lockscreen(&lock);
    sh.shoot(&win, size, &format!("{}_80_lockscreen", cfg.tag));
    lock.hide().unwrap();
}

impl Shooter {
    /// Box-downscales a shot so it fits 400x800 (portrait) / 800x400 (landscape).
    fn thumb(&self, name: &str, w: u32, h: u32, buf: &[Rgb8Pixel]) {
        let f = ((w as f32 / 400.0).max(h as f32 / 800.0)).ceil().max(1.0) as u32;
        let f = if w > h { ((w as f32 / 800.0).max(h as f32 / 400.0)).ceil().max(1.0) as u32 } else { f };
        let (tw, th) = (w / f, h / f);
        let mut out = vec![0u8; (tw * th * 3) as usize];
        for ty in 0..th {
            for tx in 0..tw {
                let mut acc = [0u32; 3];
                for dy in 0..f {
                    for dx in 0..f {
                        let p = buf[((ty * f + dy) * w + tx * f + dx) as usize];
                        acc[0] += p.r as u32;
                        acc[1] += p.g as u32;
                        acc[2] += p.b as u32;
                    }
                }
                let i = ((ty * tw + tx) * 3) as usize;
                for k in 0..3 {
                    out[i + k] = (acc[k] / (f * f)) as u8;
                }
            }
        }
        self.thumbs.borrow_mut().push((name.to_string(), tw, th, out));
    }

    /// Packs thumbnails into contact sheets (`sheet_NN.png`, at most 1600 px wide, 2 rows).
    pub(crate) fn write_sheets(&self) {
        let thumbs = self.thumbs.borrow();
        let mut index = String::new();
        let (max_w, gap) = (1600u32, 8u32);
        let mut sheets: Vec<Vec<usize>> = vec![vec![]];
        let (mut x, mut row, mut row_h) = (0u32, 0u32, 0u32);
        for (i, (_, w, h, _)) in thumbs.iter().enumerate() {
            if x + w > max_w {
                x = 0;
                row += 1;
                row_h = 0;
            }
            if row >= 2 || (row == 1 && row_h == 0 && *h > 420 && thumbs[sheets.last().unwrap()[0]].2 > 420 && false) {
                sheets.push(vec![]);
                x = 0;
                row = 0;
            }
            sheets.last_mut().unwrap().push(i);
            x += w + gap;
            row_h = row_h.max(*h);
        }
        for (si, sheet) in sheets.iter().enumerate().filter(|(_, s)| !s.is_empty()) {
            // Layout again to get the size.
            let mut pos = vec![];
            let (mut x, mut y, mut rh, mut sw) = (0u32, 0u32, 0u32, 0u32);
            for &i in sheet {
                let (_, w, h, _) = &thumbs[i];
                if x + w > max_w {
                    x = 0;
                    y += rh + gap;
                    rh = 0;
                }
                pos.push((x, y));
                x += w + gap;
                sw = sw.max(x);
                rh = rh.max(*h);
            }
            let sh = y + rh;
            let mut img = vec![Rgb8Pixel::new(40, 40, 40); (sw * sh) as usize];
            for (k, &i) in sheet.iter().enumerate() {
                let (name, w, h, px) = &thumbs[i];
                let (ox, oy) = pos[k];
                for ty in 0..*h {
                    for tx in 0..*w {
                        let s = ((ty * w + tx) * 3) as usize;
                        img[((oy + ty) * sw + ox + tx) as usize] = Rgb8Pixel::new(px[s], px[s + 1], px[s + 2]);
                    }
                }
                index.push_str(&format!("sheet_{si:02}: {name}\n"));
            }
            save_png(&self.out.join(format!("sheet_{si:02}.png")), sw, sh, &img);
        }
        std::fs::write(self.out.join("sheets.txt"), index).unwrap();
    }
}
