//! The lockscreen player (`LockscreenActivity`) and its trigger (`LockscreenTrigger`).

use crate::platform::{PlatformRequest, PlatformResponse};
use crate::runtime::AppRuntime;
use crate::text::Text;

/// Notification id of the lockscreen launch notification (`LOCKSCREEN_NOTIFICATION_CODE`).
pub const LOCKSCREEN_NOTIFICATION_CODE: i32 = 0xA0A2;
/// How long the launch notification lives.
pub const NOTIFICATION_TIMEOUT_MS: u64 = 5000;
/// The notification channel name key.
pub const CHANNEL_NAME: &str = "lbl_lockscreen_player";

/// `LockscreenTrigger.onReceive(ACTION_SCREEN_ON)`: the title of the full-screen notification to
/// post, or `None` when the player should not be shown (setting off, nothing playing, not
/// locked, or full-screen intents not allowed).
pub fn on_screen_on(rt: &AppRuntime) -> Option<String> {
    if !rt.settings().playback().lockscreen_player {
        return None;
    }
    let song = rt.playback().current_song()?;
    if !rt.playback().progression().is_playing {
        return None;
    }
    let platform = rt.platform();
    if !platform.is_keyguard_locked() || !platform.can_show_full_screen() {
        return None;
    }
    let title = rt.resolve(&crate::format::name(&song.song().name));
    platform.show_lockscreen_player(&title);
    Some(title)
}

/// Turning the "lockscreen player" setting on asks for the needed access
/// (`requestLockscreenAccess`); if refused, the setting is turned back off.
pub fn enable_lockscreen_player(rt: &AppRuntime) {
    rt.settings().set_lockscreen_player(true);
    let settings = rt.settings().clone();
    rt.platform().request(
        PlatformRequest::LockscreenAccess,
        Box::new(move |r| {
            if !matches!(r, PlatformResponse::Granted(true)) {
                settings.set_lockscreen_player(false);
            }
        }),
    );
}

/// What the lockscreen activity should do after a state change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockscreenAction {
    /// Keep showing.
    Stay,
    /// Close (no song, or the device got unlocked).
    Finish,
    /// Ask the platform to dismiss the keyguard, then close (back press / swipe up).
    RequestUnlock,
}

/// The lockscreen player model: use a [`PlaybackViewModel`](super::PlaybackViewModel) for
/// song / play state / position and controls; this adds the activity's rules.
pub struct LockscreenModel {
    rt: AppRuntime,
}

impl LockscreenModel {
    /// Create it.
    pub fn new(rt: &AppRuntime) -> Self {
        LockscreenModel { rt: rt.clone() }
    }

    /// Re-check after song changes, `onStop` and focus changes.
    pub fn check(&self) -> LockscreenAction {
        if self.rt.playback().current_song().is_none() || !self.rt.platform().is_keyguard_locked() {
            LockscreenAction::Finish
        } else {
            LockscreenAction::Stay
        }
    }

    /// Back press / swipe up.
    pub fn request_unlock(&self) -> LockscreenAction {
        if self.rt.platform().is_keyguard_locked() { LockscreenAction::RequestUnlock } else { LockscreenAction::Finish }
    }

    /// The content description of the cover.
    pub fn cover_description(&self) -> Option<Text> {
        let song = self.rt.playback().current_song()?;
        let album = &song.library().album(song.song().album).name;
        Some(Text::fmt("desc_album_cover", vec![crate::format::name(album).into()]))
    }
}
