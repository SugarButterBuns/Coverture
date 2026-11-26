/*
 * Copyright (c) 2026 Coverture Project
 * LockscreenTrigger.kt is part of Coverture, a fork of Auxio.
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

import android.Manifest
import android.app.KeyguardManager
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.os.Build
import androidx.core.app.NotificationChannelCompat
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import javax.inject.Inject
import org.oxycblt.auxio.BuildConfig
import org.oxycblt.auxio.IntegerTable
import org.oxycblt.auxio.R
import org.oxycblt.auxio.music.resolve
import org.oxycblt.auxio.playback.PlaybackSettings
import org.oxycblt.auxio.playback.state.PlaybackStateManager
import timber.log.Timber as L

/**
 * Opens [LockscreenActivity] whenever the screen turns on while the device is locked and music is
 * playing.
 *
 * Android 10+ doesn't let apps open screens from the background, and Android 15 closed the
 * remaining loopholes. The supported way to show a screen over the lock screen is a full-screen
 * notification (what alarm and calling apps use). The notification is silent and is removed as
 * soon as the activity opens.
 *
 * We react to the screen turning *on* rather than off, because a full-screen notification posted
 * while the screen is off would wake the device straight back up.
 */
class LockscreenTrigger
private constructor(
    private val context: Context,
    private val playbackManager: PlaybackStateManager,
    private val playbackSettings: PlaybackSettings,
) : BroadcastReceiver() {
    class Factory
    @Inject
    constructor(
        private val playbackManager: PlaybackStateManager,
        private val playbackSettings: PlaybackSettings,
    ) {
        fun create(context: Context) = LockscreenTrigger(context, playbackManager, playbackSettings)
    }

    private val notificationManager = NotificationManagerCompat.from(context)
    private val keyguardManager = context.getSystemService(KeyguardManager::class.java)

    fun attach() {
        ContextCompat.registerReceiver(
            context,
            this,
            IntentFilter(Intent.ACTION_SCREEN_ON),
            ContextCompat.RECEIVER_NOT_EXPORTED,
        )
        // Prepare the channel and launch intent now rather than when the screen turns on.
        createChannel()
        launch
    }

    // Built once up front: every millisecond between the screen turning on and the player
    // appearing is time the stock lock screen is visible.
    private val launch: PendingIntent by lazy {
        PendingIntent.getActivity(
            context,
            IntegerTable.REQUEST_CODE,
            Intent(context, LockscreenActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
    }

    fun release() {
        context.unregisterReceiver(this)
        notificationManager.cancel(IntegerTable.LOCKSCREEN_NOTIFICATION_CODE)
    }

    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action != Intent.ACTION_SCREEN_ON) return
        if (!playbackSettings.lockscreenPlayer) return
        val song = playbackManager.currentSong ?: return
        // Only while music is actually playing. When paused, Android freezes the app in the
        // background (it is no longer a foreground service) and this receiver stops running, so
        // a paused song could only ever show the player unpredictably. Playing is also when the
        // player is wanted: a paused song from an app the user closed shouldn't pop up.
        if (!playbackManager.progression.isPlaying) return
        if (!keyguardManager.isKeyguardLocked) return
        if (!canShowFullScreen(context)) {
            L.w("Lockscreen player enabled but missing notification/full-screen permission")
            return
        }

        L.d("Screen on while locked, opening lockscreen player")
        val notification =
            NotificationCompat.Builder(context, CHANNEL_ID)
                .setSmallIcon(R.drawable.ic_auxio_24)
                .setContentTitle(song.name.resolve(context))
                .setCategory(NotificationCompat.CATEGORY_TRANSPORT)
                .setPriority(NotificationCompat.PRIORITY_HIGH)
                .setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
                .setFullScreenIntent(launch, true)
                .setContentIntent(launch)
                .setAutoCancel(true)
                .setOnlyAlertOnce(true)
                // Safety net: never linger if the system shows it instead of opening the player.
                .setTimeoutAfter(NOTIFICATION_TIMEOUT_MS)
                .build()
        @Suppress("MissingPermission") // Checked in canShowFullScreen
        notificationManager.notify(IntegerTable.LOCKSCREEN_NOTIFICATION_CODE, notification)
    }

    private fun createChannel() {
        // High importance is required for full-screen intents. No sound, vibration or badge.
        val channel =
            NotificationChannelCompat.Builder(CHANNEL_ID, NotificationManagerCompat.IMPORTANCE_HIGH)
                .setName(context.getString(R.string.lbl_lockscreen_player))
                .setSound(null, null)
                .setVibrationEnabled(false)
                .setLightsEnabled(false)
                .setShowBadge(false)
                .build()
        notificationManager.createNotificationChannel(channel)
    }

    companion object {
        private const val CHANNEL_ID = BuildConfig.APPLICATION_ID + ".channel.LOCKSCREEN"
        private const val NOTIFICATION_TIMEOUT_MS = 5000L

        /** Whether the system will let us open the lockscreen player at all. */
        fun canShowFullScreen(context: Context): Boolean {
            if (
                Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
                    ContextCompat.checkSelfPermission(
                        context,
                        Manifest.permission.POST_NOTIFICATIONS,
                    ) != PackageManager.PERMISSION_GRANTED
            ) {
                return false
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                return context.getSystemService(NotificationManager::class.java)
                    .canUseFullScreenIntent()
            }
            return true
        }
    }
}
