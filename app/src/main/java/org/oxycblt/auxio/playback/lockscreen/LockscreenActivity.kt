/*
 * Copyright (c) 2026 Coverture Project
 * LockscreenActivity.kt is part of Coverture, a fork of Auxio.
 *
 * This program is free software: you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation, either version 3 of the License, or
 * (at your option) any later version.
 *
 * This program is distributed in the hope that it will be useful,
 * but WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
 * GNU General Public License for more details.
 *
 * You should have received a copy of the GNU General Public License
 * along with this program.  If not, see <https://www.gnu.org/licenses/>.
 */

package org.oxycblt.auxio.playback.lockscreen

import android.annotation.SuppressLint
import android.app.KeyguardManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.graphics.Bitmap
import android.graphics.RenderEffect
import android.graphics.Shader
import android.os.Build
import android.os.Bundle
import android.view.GestureDetector
import android.view.MotionEvent
import android.view.WindowManager
import androidx.activity.OnBackPressedCallback
import androidx.activity.viewModels
import androidx.appcompat.app.AppCompatActivity
import androidx.appcompat.app.AppCompatDelegate
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import androidx.core.graphics.scale
import androidx.core.view.WindowCompat
import androidx.core.view.updatePadding
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import coil3.request.ImageRequest
import dagger.hilt.android.AndroidEntryPoint
import javax.inject.Inject
import kotlin.math.abs
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import org.oxycblt.auxio.IntegerTable
import org.oxycblt.auxio.R
import org.oxycblt.auxio.databinding.ActivityLockscreenBinding
import org.oxycblt.auxio.image.BitmapProvider
import org.oxycblt.auxio.music.resolve
import org.oxycblt.auxio.music.resolveNames
import org.oxycblt.auxio.playback.PlaybackViewModel
import org.oxycblt.auxio.playback.msToDs
import org.oxycblt.auxio.playback.ui.StyledSeekBar
import org.oxycblt.auxio.ui.UISettings
import org.oxycblt.auxio.util.systemBarInsetsCompat
import org.oxycblt.musikr.Song
import timber.log.Timber as L

/**
 * A full-screen player shown over the lock screen, with the album cover shown in full.
 *
 * It is launched by [LockscreenTrigger] through a full-screen notification when the screen turns
 * on while the device is locked. It never unlocks anything itself: swiping up (or pressing back)
 * asks the system to show its own unlock prompt, and the activity closes once the device is
 * unlocked.
 */
@AndroidEntryPoint
class LockscreenActivity : AppCompatActivity(), StyledSeekBar.Listener {
    @Inject lateinit var uiSettings: UISettings
    @Inject lateinit var bitmapProvider: BitmapProvider

    private val playbackModel: PlaybackViewModel by viewModels()
    private lateinit var binding: ActivityLockscreenBinding
    private var shownSong: Song? = null

    // Closes the player once the user has unlocked the device by any means.
    private val unlockReceiver =
        object : BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) {
                L.d("Device unlocked, closing lockscreen player")
                finish()
            }
        }

    override fun onCreate(savedInstanceState: Bundle?) {
        // Always dark, like the system lock screen.
        delegate.localNightMode = AppCompatDelegate.MODE_NIGHT_YES
        // Hilt injects uiSettings during super.onCreate(), so the theme can only be set after
        // it (as MainActivity does) and before any views are inflated.
        super.onCreate(savedInstanceState)
        setTheme(uiSettings.accent.blackTheme)
        // The accent theme above brings back the default animations, so turn them off here too.
        window.setWindowAnimations(0)
        disableOpenAnimation()
        showOverLockScreen()

        binding = ActivityLockscreenBinding.inflate(layoutInflater)
        setContentView(binding.root)
        WindowCompat.setDecorFitsSystemWindows(window, false)
        binding.lockscreenContent.setOnApplyWindowInsetsListener { view, insets ->
            val bars = insets.systemBarInsetsCompat
            view.updatePadding(top = bars.top, bottom = bars.bottom)
            insets
        }

        // Long titles scroll slowly (the style's marquee only runs on a "selected" view), the
        // same way the app's Now Playing screen does.
        binding.lockscreenSong.isSelected = true
        binding.lockscreenSeekBar.listener = this
        binding.lockscreenSkipPrev.setOnClickListener { playbackModel.prev() }
        binding.lockscreenPlayPause.setOnClickListener { playbackModel.togglePlaying() }
        binding.lockscreenSkipNext.setOnClickListener { playbackModel.next() }
        binding.lockscreenUnlock.setOnClickListener { requestUnlock() }
        setupSwipeUp()
        onBackPressedDispatcher.addCallback(
            this,
            object : OnBackPressedCallback(true) {
                override fun handleOnBackPressed() = requestUnlock()
            },
        )

        setupBackdropBlur()

        // Close once the device is unlocked: the system's "user present" broadcast, plus a check
        // whenever this window gains or loses focus (see onWindowFocusChanged). Note that
        // KeyguardManager.addKeyguardLockedStateListener can't be used: it needs a system-only
        // permission and crashed the app on Android 17.
        ContextCompat.registerReceiver(
            this,
            unlockReceiver,
            IntentFilter(Intent.ACTION_USER_PRESENT),
            ContextCompat.RECEIVER_EXPORTED,
        )

        collect(playbackModel.song, ::updateSong)
        collect(playbackModel.isPlaying, ::updatePlaying)
        collect(playbackModel.positionDs) { binding.lockscreenSeekBar.positionDs = it }

        dismissLaunchNotification()
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        dismissLaunchNotification()
    }

    override fun onStop() {
        super.onStop()
        // Gone from the screen while unlocked (e.g. the user opened something else from the
        // notification shade): nothing left to cover, so close.
        if (!getSystemService(KeyguardManager::class.java).isKeyguardLocked) {
            finish()
        }
    }

    override fun onDestroy() {
        super.onDestroy()
        runCatching { unregisterReceiver(unlockReceiver) }
        bitmapProvider.release()
    }

    override fun onSeekConfirmed(positionDs: Long) {
        playbackModel.seekTo(positionDs)
    }

    private fun disableOpenAnimation() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            overrideActivityTransition(OVERRIDE_TRANSITION_OPEN, 0, 0)
            overrideActivityTransition(OVERRIDE_TRANSITION_CLOSE, 0, 0)
        } else {
            @Suppress("DEPRECATION") overridePendingTransition(0, 0)
        }
    }

    private fun showOverLockScreen() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O_MR1) {
            setShowWhenLocked(true)
        } else {
            @Suppress("DEPRECATION")
            window.addFlags(WindowManager.LayoutParams.FLAG_SHOW_WHEN_LOCKED)
        }
    }

    private fun dismissLaunchNotification() {
        NotificationManagerCompat.from(this).cancel(IntegerTable.LOCKSCREEN_NOTIFICATION_CODE)
    }

    private fun requestUnlock() {
        val keyguard = getSystemService(KeyguardManager::class.java)
        if (!keyguard.isKeyguardLocked) {
            finish()
            return
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            // Shows the system's own unlock prompt (PIN, pattern, fingerprint...). If that
            // succeeds, ACTION_USER_PRESENT closes this activity.
            keyguard.requestDismissKeyguard(this, null)
        } else {
            // Older versions: just get out of the way and reveal the system lock screen.
            finish()
        }
    }

    @SuppressLint("ClickableViewAccessibility")
    private fun setupSwipeUp() {
        val minFling = resources.displayMetrics.density * SWIPE_MIN_DP
        val detector =
            GestureDetector(
                this,
                object : GestureDetector.SimpleOnGestureListener() {
                    override fun onDown(e: MotionEvent) = true

                    override fun onFling(
                        e1: MotionEvent?,
                        e2: MotionEvent,
                        velocityX: Float,
                        velocityY: Float,
                    ): Boolean {
                        val start = e1 ?: return false
                        val dy = start.y - e2.y
                        if (dy > minFling && dy > abs(e2.x - start.x)) {
                            requestUnlock()
                            return true
                        }
                        return false
                    }
                },
            )
        // Only the empty areas and the cover react; buttons and the seek bar keep their touches.
        binding.lockscreenRoot.setOnTouchListener { _, event -> detector.onTouchEvent(event) }
        binding.lockscreenCover.setOnTouchListener { _, event -> detector.onTouchEvent(event) }
    }

    private fun updateSong(song: Song?) {
        if (song == null) {
            // Playback session ended; nothing to show.
            L.d("No song, closing lockscreen player")
            finish()
            return
        }
        binding.lockscreenSong.text = song.name.resolve(this)
        binding.lockscreenArtist.text = song.artists.resolveNames(this)
        binding.lockscreenSeekBar.durationDs = song.durationMs.msToDs()
        if (song == shownSong) return
        shownSong = song
        bitmapProvider.load(
            song,
            object : BitmapProvider.Target {
                override fun onConfigRequest(builder: ImageRequest.Builder) =
                    // Big enough for any phone screen without decoding huge originals.
                    builder.size(COVER_SIZE_PX)

                override fun onCompleted(bitmap: Bitmap?) = showCover(bitmap)
            },
        )
    }

    private fun showCover(bitmap: Bitmap?) {
        if (bitmap == null) {
            binding.lockscreenCover.setImageResource(R.drawable.ic_song_48)
            binding.lockscreenBackdrop.setImageDrawable(null)
            return
        }
        binding.lockscreenCover.setImageBitmap(bitmap)
        // Backdrop: a small copy of the cover, blurred. Shrinking first keeps it cheap. Android
        // 12+ blurs it smoothly on the GPU; older versions just stretch a tinier copy, which
        // blurs it well enough with no extra libraries.
        val width =
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) BLUR_WIDTH_PX else OLD_BLUR_WIDTH_PX
        val ratio = bitmap.height.toFloat() / bitmap.width
        val small = bitmap.scale(width, (width * ratio).toInt().coerceAtLeast(1))
        binding.lockscreenBackdrop.setImageBitmap(small)
    }

    private fun setupBackdropBlur() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            val radius = resources.displayMetrics.density * BLUR_RADIUS_DP
            // Purely cosmetic: never let it take the player (and playback) down.
            runCatching {
                    binding.lockscreenBackdrop.setRenderEffect(
                        RenderEffect.createBlurEffect(radius, radius, Shader.TileMode.CLAMP)
                    )
                }
                .onFailure { L.w("Backdrop blur unavailable: $it") }
        }
    }

    override fun onUserLeaveHint() {
        super.onUserLeaveHint()
        // The system's own swipe-up-from-the-bottom (home) gesture can't be intercepted, and
        // over the lock screen it would just reveal the normal lock screen. Android tells us the
        // user is leaving, so ask for the unlock prompt right away to go straight to the
        // passcode screen, as swiping anywhere else on the player does.
        L.d("Home gesture over lockscreen player, requesting unlock prompt")
        requestUnlock()
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        // Unlocking (e.g. by fingerprint) while this is on screen shifts window focus; if the
        // device is no longer locked there's nothing left to cover.
        if (!getSystemService(KeyguardManager::class.java).isKeyguardLocked) {
            L.d("Device unlocked, closing lockscreen player")
            finish()
        }
    }

    private fun updatePlaying(isPlaying: Boolean) {
        binding.lockscreenPlayPause.isChecked = isPlaying
        binding.lockscreenSeekBar.setWaveEnabled(isPlaying)
    }

    private fun <T> collect(flow: StateFlow<T>, block: (T) -> Unit) {
        block(flow.value)
        lifecycleScope.launch {
            repeatOnLifecycle(Lifecycle.State.STARTED) { flow.collect(block) }
        }
    }

    private companion object {
        const val COVER_SIZE_PX = 1200
        const val BLUR_WIDTH_PX = 96
        const val OLD_BLUR_WIDTH_PX = 12
        const val BLUR_RADIUS_DP = 40
        const val SWIPE_MIN_DP = 80
    }
}
