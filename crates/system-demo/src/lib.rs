//! On-device harness for [`coverture_android::system`]: a minimal Slint UI (song list,
//! transport buttons, a few platform requests) and a lockscreen player window, hosted through
//! [`UiHost`]. Everything else (service, session, notification, browser, widget, lockscreen
//! rules, cover provider, Tasker) is the real system layer.
//!
//! Logs go to the `Coverture` logcat tag with a `SYSDEMO:` prefix.

#![cfg(target_os = "android")]

use std::cell::{OnceCell, RefCell};
use std::rc::Rc;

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
use musikr::SongId;
use playback::ShuffleMode;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

slint::slint! {
    #[edition = "1.19"]
    import { Button, ListView, Palette } from "std-widgets.slint";

    export struct SongRow { title: string, subtitle: string }

    export component MainWindow inherits Window {
        in property <[SongRow]> songs;
        in property <string> now-playing: "Nothing playing";
        in property <string> status: "";
        in property <bool> playing;
        callback song-clicked(int);
        callback prev();
        callback toggle();
        callback next();
        callback shuffle-all();
        callback storage();
        callback lockscreen();
        callback share();
        callback equalizer();
        callback pin-widget();
        callback observe();
        background: Palette.background;

        VerticalLayout {
            padding-top: root.safe-area-insets.top + 8px;
            padding-bottom: root.safe-area-insets.bottom + 8px;
            padding-left: 8px;
            padding-right: 8px;
            spacing: 6px;
            Text { text: "Coverture system harness"; font-size: 20px; font-weight: 700; color: Palette.foreground; }
            Text { text: root.now-playing; color: Palette.foreground; wrap: word-wrap; }
            Text { text: root.status; color: Palette.foreground; opacity: 0.7; wrap: word-wrap; }
            HorizontalLayout {
                spacing: 6px;
                Button { text: "Prev"; clicked => { root.prev(); } }
                Button { text: root.playing ? "Pause" : "Play"; clicked => { root.toggle(); } }
                Button { text: "Next"; clicked => { root.next(); } }
                Button { text: "Shuffle"; clicked => { root.shuffle-all(); } }
                Button { text: "Observe"; clicked => { root.observe(); } }
            }
            HorizontalLayout {
                spacing: 6px;
                Button { text: "Storage"; clicked => { root.storage(); } }
                Button { text: "Lockscreen"; clicked => { root.lockscreen(); } }
                Button { text: "Share"; clicked => { root.share(); } }
                Button { text: "EQ"; clicked => { root.equalizer(); } }
                Button { text: "Widget"; clicked => { root.pin-widget(); } }
            }
            ListView {
                vertical-stretch: 1;
                for s[i] in root.songs: TouchArea {
                    height: 56px;
                    clicked => { root.song-clicked(i); }
                    VerticalLayout {
                        padding: 6px;
                        alignment: center;
                        Text { text: s.title; color: Palette.foreground; font-size: 16px; }
                        Text { text: s.subtitle; color: Palette.foreground; opacity: 0.7; }
                    }
                }
            }
        }
    }

    export component LockWindow inherits Window {
        in property <image> cover-art;
        in property <image> backdrop;
        in property <string> song-title;
        in property <string> artist;
        in property <bool> playing;
        callback toggle();
        callback prev();
        callback next();
        callback unlock();
        background: #000;

        Image { width: parent.width; height: parent.height; source: root.backdrop; image-fit: cover; opacity: 0.6; }
        VerticalLayout {
            padding-top: root.safe-area-insets.top + 24px;
            padding-bottom: root.safe-area-insets.bottom + 24px;
            padding-left: 24px;
            padding-right: 24px;
            spacing: 12px;
            alignment: center;
            Image { height: 280px; source: root.cover-art; image-fit: contain; }
            Text { text: root.song-title; color: #fff; font-size: 22px; horizontal-alignment: center; }
            Text { text: root.artist; color: #ddd; font-size: 16px; horizontal-alignment: center; }
            HorizontalLayout {
                spacing: 12px;
                alignment: center;
                Button { text: "Prev"; clicked => { root.prev(); } }
                Button { text: root.playing ? "Pause" : "Play"; clicked => { root.toggle(); } }
                Button { text: "Next"; clicked => { root.next(); } }
            }
            Button { text: "Unlock"; clicked => { root.unlock(); } }
        }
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
    main: OnceCell<MainWindow>,
    lock: OnceCell<LockWindow>,
    sub: RefCell<Option<Subscription>>,
}

thread_local! {
    static MAIN: OnceCell<slint::Weak<MainWindow>> = const { OnceCell::new() };
}

fn status(text: String) {
    log::info!("SYSDEMO: {text}");
    post_to_main(move || {
        MAIN.with(|m| {
            if let Some(ui) = m.get().and_then(|w| w.upgrade()) {
                ui.set_status(text.into());
            }
        })
    });
}

fn refresh_main(rt: &AppRuntime) {
    let Some(ui) = MAIN.with(|m| m.get().and_then(|w| w.upgrade())) else { return };
    let rows: Vec<SongRow> = match rt.library() {
        Some(lib) => lib
            .songs()
            .iter()
            .map(|s| SongRow {
                title: SharedString::from(rt.resolve(&format::name(&s.name))),
                subtitle: SharedString::from(rt.resolve(&format::artist_names(&lib, &s.artists))),
            })
            .collect(),
        None => Vec::new(),
    };
    ui.set_songs(ModelRc::new(VecModel::from(rows)));
    let pm = rt.playback();
    ui.set_playing(pm.progression().is_playing);
    ui.set_now_playing(
        match pm.current_song() {
            Some(s) => format!("Now playing: {} ({}/{})", rt.resolve(&format::name(&s.song().name)), pm.index().map_or(0, |i| i + 1), pm.queue().len()),
            None => "Nothing playing".into(),
        }
        .into(),
    );
}

fn create_main(rt: &AppRuntime) -> MainWindow {
    let ui = MainWindow::new().expect("creating the main window");
    MAIN.with(|m| {
        let _ = m.set(ui.as_weak());
    });
    let r = rt.clone();
    ui.on_song_clicked(move |i| {
        let Some(cf) = r.command_factory() else { return };
        match cf.song_from_all(SongId(i as u32), ShuffleMode::Off) {
            Some(cmd) => r.playback().play(cmd),
            None => status(format!("cannot play song {i}")),
        }
    });
    let r = rt.clone();
    ui.on_prev(move || r.playback().prev());
    let r = rt.clone();
    ui.on_toggle(move || r.playback().toggle_playing());
    let r = rt.clone();
    ui.on_next(move || r.playback().next());
    let r = rt.clone();
    ui.on_shuffle_all(move || {
        if let Some(cmd) = r.command_factory().and_then(|cf| cf.all(ShuffleMode::On)) {
            r.playback().play(cmd);
        }
    });
    let r = rt.clone();
    ui.on_storage(move || {
        let r2 = r.clone();
        r.platform().request(
            PlatformRequest::StoragePermission,
            Box::new(move |resp| {
                status(format!("storage permission: {resp:?}"));
                if matches!(resp, PlatformResponse::Granted(true)) {
                    r2.refresh();
                }
            }),
        );
    });
    let r = rt.clone();
    ui.on_lockscreen(move || {
        coverture_core::vm::lockscreen::enable_lockscreen_player(&r);
        status(format!("lockscreen player setting: {}", r.settings().playback().lockscreen_player));
    });
    let r = rt.clone();
    ui.on_share(move || {
        if let Some(s) = r.playback().current_song() {
            let ok = r.platform().share(&[(s.song().uri.clone(), "audio/*".into())]);
            status(format!("share: {ok}"));
        }
    });
    let r = rt.clone();
    ui.on_equalizer(move || {
        let ok = r.platform().open_equalizer(r.playback().audio_session_id());
        status(format!("equalizer: {ok}"));
    });
    ui.on_pin_widget(pin_widget);
    let r = rt.clone();
    ui.on_observe(move || {
        let on = !r.settings().should_be_observing();
        r.settings().set_observing(on);
        status(format!("observing: {on}"));
    });
    ui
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
        Rc::new(MainHooks { ui: ui.clone_strong() })
    }

    fn lockscreen_activity(&self, _env: &mut JNIEnv, _activity: &Activity, rt: &AppRuntime, lockscreen: Lockscreen) -> Rc<dyn ActivityHooks> {
        let ui = self.lock.get_or_init(|| {
            let ui = LockWindow::new().expect("creating the lockscreen window");
            let r = rt.clone();
            ui.on_toggle(move || r.playback().toggle_playing());
            let r = rt.clone();
            ui.on_prev(move || r.playback().prev());
            let r = rt.clone();
            ui.on_next(move || r.playback().next());
            ui
        });
        let l = lockscreen.clone();
        ui.on_unlock(move || l.request_unlock());
        Rc::new(LockHooks { ui: ui.clone_strong(), rt: rt.clone(), lockscreen, sub: RefCell::new(None) })
    }

    fn on_launch(&self, _env: &mut JNIEnv, _activity: &Activity, action: &LaunchAction) {
        status(format!("launch action: {action:?}"));
    }
}

struct MainHooks {
    ui: MainWindow,
}

impl ActivityHooks for MainHooks {
    fn on_create(&self, env: &mut JNIEnv, activity: &Activity, _saved: &JObject) {
        log::info!("SYSDEMO: main onCreate");
        if let Err(e) = coverture_android::ui::set_content(env, activity, self.ui.window()) {
            log::error!("SYSDEMO: set_content failed: {e}");
        }
    }
}

struct LockHooks {
    ui: LockWindow,
    rt: AppRuntime,
    lockscreen: Lockscreen,
    sub: RefCell<Option<Subscription>>,
}

fn refresh_lock(ui: &LockWindow, rt: &AppRuntime) {
    let pm = rt.playback();
    ui.set_playing(pm.progression().is_playing);
    if let Some(s) = pm.current_song() {
        ui.set_song_title(rt.resolve(&format::name(&s.song().name)).into());
        ui.set_artist(rt.resolve(&format::artist_names(s.library(), &s.song().artists)).into());
    }
}

impl ActivityHooks for LockHooks {
    fn on_create(&self, env: &mut JNIEnv, activity: &Activity, _saved: &JObject) {
        log::info!("SYSDEMO: lockscreen onCreate");
        if let Err(e) = coverture_android::ui::set_content(env, activity, self.ui.window()) {
            log::error!("SYSDEMO: set_content failed: {e}");
        }
        refresh_lock(&self.ui, &self.rt);
        let weak = self.ui.as_weak();
        self.lockscreen.load_art(move |art| {
            let Some(ui) = weak.upgrade() else { return };
            match art {
                Some(art) => {
                    log::info!("SYSDEMO: lockscreen art {}x{} backdrop {}x{}", art.cover.width, art.cover.height, art.backdrop.width, art.backdrop.height);
                    ui.set_cover_art(art.cover_image());
                    ui.set_backdrop(art.backdrop_image());
                }
                None => log::info!("SYSDEMO: lockscreen has no art"),
            }
        });
        let r = self.rt.clone();
        let ui = self.ui.as_weak();
        let sub = self.rt.subscribe(move |e| {
            if matches!(e, AppEvent::Playback(_)) {
                let r = r.clone();
                let ui = ui.clone();
                post_to_main(move || {
                    if let Some(ui) = ui.upgrade() {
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
