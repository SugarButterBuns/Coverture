//! On-device harness for [`coverture_android::system`]: a minimal UI (song list,
//! transport buttons, a few platform requests) and a lockscreen player window, hosted through
//! [`UiHost`]. Everything else (service, session, notification, browser, widget, lockscreen
//! rules, cover provider, Tasker) is the real system layer.
//!
//! Logs go to the `Coverture` logcat tag with a `SYSDEMO:` prefix.

#![cfg(target_os = "android")]

#[path = "../../android-demo/src/kit.rs"]
mod kit;

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};

use coverture_android::components::{Activity, ActivityHooks};
use coverture_android::jni::JNIEnv;
use coverture_android::jni::objects::JObject;
use coverture_android::main_thread::post_to_main;
use coverture_android::system::{self, Lockscreen, SystemConfig, UiHost};
use coverture_core::format;
use coverture_core::model::LocationMode;
use coverture_core::platform::{PlatformRequest, PlatformResponse};
use coverture_core::runtime::{AppEvent, AppRuntime, LaunchAction};
use coverture_core::util::Subscription;
use coverture_ui::{Align, Color, Image, Rect, Scroll, SharedString, Ui, Window, mark_dirty};
use kit::{BODY, Column, HEADING, TITLE};
use musikr::SongId;
use playback::ShuffleMode;

type Click = Rc<dyn Fn()>;

struct MainWindow {
    window: Window,
    rt: AppRuntime,
    /// Title and artists of every song.
    songs: RefCell<Vec<(SharedString, SharedString)>>,
    now_playing: RefCell<String>,
    status: RefCell<String>,
    playing: Cell<bool>,
    scroll: Rc<Scroll>,
}

impl MainWindow {
    fn view(&self, ui: &mut Ui) {
        let mut col = Column::new(ui, self.window.system_dark());
        let c = col.c;
        let act = |f: fn(&AppRuntime)| -> Click {
            let rt = self.rt.clone();
            Rc::new(move || f(&rt))
        };
        col.text(ui, "Coverture system harness", &HEADING, c.text);
        col.text(ui, &self.now_playing.borrow(), &BODY, c.text);
        col.text(ui, &self.status.borrow(), &BODY, c.dim);
        col.buttons(ui, &[
            ("Prev", act(|rt| rt.playback().prev())),
            (if self.playing.get() { "Pause" } else { "Play" }, act(|rt| rt.playback().toggle_playing())),
            ("Next", act(|rt| rt.playback().next())),
            ("Shuffle", act(shuffle_all)),
            ("Observe", act(toggle_observing)),
        ]);
        col.buttons(ui, &[
            ("Storage", act(ask_for_storage)),
            ("Lockscreen", act(enable_lockscreen)),
            ("Share", act(share)),
            ("EQ", act(open_equalizer)),
            ("Widget", Rc::new(pin_widget)),
        ]);
        let rt = self.rt.clone();
        let songs = self.songs.borrow();
        col.list(ui, &self.scroll, songs.len(), 56.0, Rc::new(move |i| play_song(&rt, i)), |ui, i, r| {
            let mut r = r.inset(6.0, 6.0);
            let title = r.cut_top(r.h / 2.0);
            ui.text(title, &songs[i].0, &TITLE, Align::Left, c.text);
            ui.text(r, &songs[i].1, &BODY, Align::Left, c.dim);
        });
    }
}

struct LockWindow {
    window: Window,
    rt: AppRuntime,
    lockscreen: RefCell<Option<Lockscreen>>,
    cover: RefCell<Image>,
    backdrop: RefCell<Image>,
    title: RefCell<SharedString>,
    artist: RefCell<SharedString>,
    playing: Cell<bool>,
}

impl LockWindow {
    fn view(&self, ui: &mut Ui) {
        let mut col = Column::new(ui, true);
        let c = col.c;
        let (w, h) = ui.size();
        ui.push_alpha(0.6);
        ui.image(Rect::new(0.0, 0.0, w, h), &self.backdrop.borrow(), 0.0);
        ui.pop_alpha();
        col.take((h - 520.0).max(0.0) / 2.0);
        let art = col.take(280.0);
        let size = self.cover.borrow().size();
        ui.image(art.fit(size.width as f32, size.height as f32), &self.cover.borrow(), 0.0);
        let row = col.take(32.0);
        ui.text(row, &self.title.borrow(), &HEADING, Align::Center, Color::WHITE);
        let row = col.take(24.0);
        ui.text(row, &self.artist.borrow(), &TITLE, Align::Center, c.dim);
        let act = |f: fn(&AppRuntime)| -> Click {
            let rt = self.rt.clone();
            Rc::new(move || f(&rt))
        };
        col.buttons(ui, &[
            ("Prev", act(|rt| rt.playback().prev())),
            (if self.playing.get() { "Pause" } else { "Play" }, act(|rt| rt.playback().toggle_playing())),
            ("Next", act(|rt| rt.playback().next())),
        ]);
        let lockscreen = self.lockscreen.borrow().clone();
        col.buttons(ui, &[(
            "Unlock",
            Rc::new(move || {
                if let Some(l) = &lockscreen {
                    l.request_unlock();
                }
            }),
        )]);
    }
}

coverture_android::android_main!(init);

fn init() {
    log::info!("SYSDEMO: init");
    let config = SystemConfig {
        localizer: None,
        // The harness scans the media database (no folder picking needed).
        runtime_factory: Some(Box::new(|platform| {
            let rt = AppRuntime::new(platform)?;
            if rt.settings().location_mode() != LocationMode::MediaStore {
                rt.settings().set_location_mode(LocationMode::MediaStore);
            }
            Ok(rt)
        })),
    };
    system::start(config, || Rc::new(DemoUi::default()));
}

#[derive(Default)]
struct DemoUi {
    main: OnceCell<Rc<MainWindow>>,
    lock: OnceCell<Rc<LockWindow>>,
    sub: RefCell<Option<Subscription>>,
}

thread_local! {
    static MAIN: OnceCell<Weak<MainWindow>> = const { OnceCell::new() };
    /// Kept here because core events arrive on any thread, which an `Rc` may not visit.
    static LOCK: RefCell<Weak<LockWindow>> = const { RefCell::new(Weak::new()) };
}

fn status(text: String) {
    log::info!("SYSDEMO: {text}");
    post_to_main(move || {
        MAIN.with(|m| {
            if let Some(ui) = m.get().and_then(|w| w.upgrade()) {
                *ui.status.borrow_mut() = text;
                mark_dirty();
            }
        })
    });
}

fn refresh_main(rt: &AppRuntime) {
    let Some(ui) = MAIN.with(|m| m.get().and_then(|w| w.upgrade())) else { return };
    let rows: Vec<(SharedString, SharedString)> = match rt.library() {
        Some(lib) => lib
            .songs()
            .iter()
            .map(|s| (rt.resolve(&format::name(&s.name)).into(), rt.resolve(&format::artist_names(&lib, &s.artists)).into()))
            .collect(),
        None => Vec::new(),
    };
    *ui.songs.borrow_mut() = rows;
    let pm = rt.playback();
    ui.playing.set(pm.progression().is_playing);
    *ui.now_playing.borrow_mut() = match pm.current_song() {
        Some(s) => format!("Now playing: {} ({}/{})", rt.resolve(&format::name(&s.song().name)), pm.index().map_or(0, |i| i + 1), pm.queue().len()),
        None => "Nothing playing".into(),
    };
    mark_dirty();
}

fn create_main(rt: &AppRuntime) -> Rc<MainWindow> {
    let ui = Rc::new(MainWindow {
        window: Window::new().expect("creating the main window"),
        rt: rt.clone(),
        songs: RefCell::default(),
        now_playing: RefCell::default(),
        status: RefCell::default(),
        playing: Cell::new(false),
        scroll: Scroll::new(),
    });
    // Weak: the window belongs to the state it shows.
    let weak = Rc::downgrade(&ui);
    MAIN.with(|m| {
        let _ = m.set(weak.clone());
    });
    ui.window.set_view(move |ui| {
        if let Some(w) = weak.upgrade() {
            w.view(ui);
        }
    });
    ui
}

fn create_lock(rt: &AppRuntime) -> Rc<LockWindow> {
    let ui = Rc::new(LockWindow {
        window: Window::new().expect("creating the lockscreen window"),
        rt: rt.clone(),
        lockscreen: RefCell::new(None),
        cover: RefCell::default(),
        backdrop: RefCell::default(),
        title: RefCell::default(),
        artist: RefCell::default(),
        playing: Cell::new(false),
    });
    let weak = Rc::downgrade(&ui);
    ui.window.set_view(move |ui| {
        if let Some(w) = weak.upgrade() {
            w.view(ui);
        }
    });
    ui
}

fn play_song(rt: &AppRuntime, i: usize) {
    let Some(cf) = rt.command_factory() else { return };
    match cf.song_from_all(SongId(i as u32), ShuffleMode::Off) {
        Some(cmd) => rt.playback().play(cmd),
        None => status(format!("cannot play song {i}")),
    }
}

fn shuffle_all(rt: &AppRuntime) {
    if let Some(cmd) = rt.command_factory().and_then(|cf| cf.all(ShuffleMode::On)) {
        rt.playback().play(cmd);
    }
}

fn ask_for_storage(rt: &AppRuntime) {
    let r = rt.clone();
    rt.platform().request(
        PlatformRequest::StoragePermission,
        Box::new(move |resp| {
            status(format!("storage permission: {resp:?}"));
            if matches!(resp, PlatformResponse::Granted(true)) {
                r.refresh();
            }
        }),
    );
}

fn enable_lockscreen(rt: &AppRuntime) {
    coverture_core::vm::lockscreen::enable_lockscreen_player(rt);
    status(format!("lockscreen player setting: {}", rt.settings().playback().lockscreen_player));
}

fn share(rt: &AppRuntime) {
    if let Some(s) = rt.playback().current_song() {
        let ok = rt.platform().share(&[(s.song().uri.clone(), "audio/*".into())]);
        status(format!("share: {ok}"));
    }
}

fn open_equalizer(rt: &AppRuntime) {
    let ok = rt.platform().open_equalizer(rt.playback().audio_session_id());
    status(format!("equalizer: {ok}"));
}

fn toggle_observing(rt: &AppRuntime) {
    let on = !rt.settings().should_be_observing();
    rt.settings().set_observing(on);
    status(format!("observing: {on}"));
}

/// `AppWidgetManager.requestPinAppWidget` (the launcher shows its "add widget" dialog).
fn pin_widget() {
    use coverture_android::jni::objects::JValue;
    let r = coverture_android::rt::with_env(|env| {
        let ctx = coverture_android::rt::context()?;
        let awm = env
            .call_static_method(
                "android/appwidget/AppWidgetManager",
                "getInstance",
                "(Landroid/content/Context;)Landroid/appwidget/AppWidgetManager;",
                &[JValue::Object(ctx)],
            )?
            .l()?;
        let cls = coverture_android::rt::class(env, "org/oxycblt/auxio/widgets/WidgetProvider")?;
        let cn = env.new_object(
            "android/content/ComponentName",
            "(Landroid/content/Context;Ljava/lang/Class;)V",
            &[JValue::Object(ctx), JValue::Object(cls.as_obj())],
        )?;
        let null = JObject::null();
        env.call_method(
            &awm,
            "requestPinAppWidget",
            "(Landroid/content/ComponentName;Landroid/os/Bundle;Landroid/app/PendingIntent;)Z",
            &[JValue::Object(&cn), JValue::Object(&null), JValue::Object(&null)],
        )?
        .z()
    });
    status(format!("requestPinAppWidget: {r:?}"));
}

impl DemoUi {
    fn subscribe(&self, rt: &AppRuntime) {
        if self.sub.borrow().is_some() {
            return;
        }
        let r = rt.clone();
        let sub = rt.subscribe(move |e| {
            let relevant = matches!(e, AppEvent::Music(_) | AppEvent::Playback(_));
            if relevant {
                let r = r.clone();
                post_to_main(move || refresh_main(&r));
            }
        });
        *self.sub.borrow_mut() = Some(sub);
    }
}

impl UiHost for DemoUi {
    fn main_activity(&self, _env: &mut JNIEnv, _activity: &Activity, rt: &AppRuntime) -> Rc<dyn ActivityHooks> {
        let ui = self.main.get_or_init(|| create_main(rt));
        self.subscribe(rt);
        refresh_main(rt);
        Rc::new(MainHooks { ui: ui.clone() })
    }

    fn lockscreen_activity(&self, _env: &mut JNIEnv, _activity: &Activity, rt: &AppRuntime, lockscreen: Lockscreen) -> Rc<dyn ActivityHooks> {
        let ui = self.lock.get_or_init(|| create_lock(rt));
        *ui.lockscreen.borrow_mut() = Some(lockscreen.clone());
        Rc::new(LockHooks { ui: ui.clone(), rt: rt.clone(), lockscreen, sub: RefCell::new(None) })
    }

    fn on_launch(&self, _env: &mut JNIEnv, _activity: &Activity, action: &LaunchAction) {
        status(format!("launch action: {action:?}"));
    }
}

struct MainHooks {
    ui: Rc<MainWindow>,
}

impl ActivityHooks for MainHooks {
    fn on_create(&self, env: &mut JNIEnv, activity: &Activity, _saved: &JObject) {
        log::info!("SYSDEMO: main onCreate");
        if let Err(e) = coverture_android::ui::set_content(env, activity, &self.ui.window) {
            log::error!("SYSDEMO: set_content failed: {e}");
        }
    }
}

struct LockHooks {
    ui: Rc<LockWindow>,
    rt: AppRuntime,
    lockscreen: Lockscreen,
    sub: RefCell<Option<Subscription>>,
}

fn refresh_lock(ui: &LockWindow, rt: &AppRuntime) {
    let pm = rt.playback();
    ui.playing.set(pm.progression().is_playing);
    if let Some(s) = pm.current_song() {
        *ui.title.borrow_mut() = rt.resolve(&format::name(&s.song().name)).into();
        *ui.artist.borrow_mut() = rt.resolve(&format::artist_names(s.library(), &s.song().artists)).into();
    }
    mark_dirty();
}

impl ActivityHooks for LockHooks {
    fn on_create(&self, env: &mut JNIEnv, activity: &Activity, _saved: &JObject) {
        log::info!("SYSDEMO: lockscreen onCreate");
        if let Err(e) = coverture_android::ui::set_content(env, activity, &self.ui.window) {
            log::error!("SYSDEMO: set_content failed: {e}");
        }
        refresh_lock(&self.ui, &self.rt);
        let weak = Rc::downgrade(&self.ui);
        self.lockscreen.load_art(move |art| {
            let Some(ui) = weak.upgrade() else { return };
            match art {
                Some(art) => {
                    log::info!("SYSDEMO: lockscreen art {}x{} backdrop {}x{}", art.cover.width, art.cover.height, art.backdrop.width, art.backdrop.height);
                    ui.cover.replace(art.cover_image());
                    ui.backdrop.replace(art.backdrop_image());
                    mark_dirty();
                }
                None => log::info!("SYSDEMO: lockscreen has no art"),
            }
        });
        let r = self.rt.clone();
        LOCK.set(Rc::downgrade(&self.ui));
        let sub = self.rt.subscribe(move |e| {
            if matches!(e, AppEvent::Playback(_)) {
                let r = r.clone();
                post_to_main(move || {
                    if let Some(ui) = LOCK.with_borrow(Weak::upgrade) {
                        refresh_lock(&ui, &r);
                    }
                });
            }
        });
        *self.sub.borrow_mut() = Some(sub);
    }

    fn on_destroy(&self, _env: &mut JNIEnv, _activity: &Activity) {
        self.sub.borrow_mut().take();
    }
}
