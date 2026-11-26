/*
 * Copyright (c) 2023 Auxio Project
 * PersonalizePreferenceFragment.kt is part of Auxio.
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

package org.oxycblt.auxio.settings.categories

import android.Manifest
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.Settings
import androidx.activity.result.contract.ActivityResultContracts
import androidx.navigation.fragment.findNavController
import androidx.preference.Preference
import androidx.preference.SwitchPreferenceCompat
import org.oxycblt.auxio.BuildConfig
import org.oxycblt.auxio.R
import org.oxycblt.auxio.playback.lockscreen.LockscreenTrigger
import org.oxycblt.auxio.settings.BasePreferenceFragment
import org.oxycblt.auxio.settings.ui.WrappedDialogPreference
import org.oxycblt.auxio.util.navigateSafe
import timber.log.Timber as L

/**
 * Personalization settings interface.
 *
 * @author Alexander Capehart (OxygenCobalt)
 */
class PersonalizePreferenceFragment : BasePreferenceFragment(R.xml.preferences_personalize) {
    // Coverture: the lockscreen player needs notification access (Android 13+) and full-screen
    // notification access (Android 14+). Ask for them when the switch is turned on.
    private val notificationPermission =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) {
            requestFullScreenAccess()
            updateLockscreenSummary()
        }

    override fun onSetupPreference(preference: Preference) {
        if (preference.key == getString(R.string.set_key_lockscreen_player)) {
            preference.onPreferenceChangeListener =
                Preference.OnPreferenceChangeListener { _, enabled ->
                    if (enabled == true) requestLockscreenAccess()
                    true
                }
        }
    }

    override fun onResume() {
        super.onResume()
        // The user may be coming back from the system settings page.
        updateLockscreenSummary()
    }

    override fun onOpenDialogPreference(preference: WrappedDialogPreference) {
        if (preference.key == getString(R.string.set_key_home_tabs)) {
            L.d("Navigating to home tab dialog")
            findNavController().navigateSafe(PersonalizePreferenceFragmentDirections.tabSettings())
        }
    }

    private fun requestLockscreenAccess() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            // Already-granted permissions return immediately, then continue in the callback.
            notificationPermission.launch(Manifest.permission.POST_NOTIFICATIONS)
        } else {
            requestFullScreenAccess()
        }
    }

    private fun requestFullScreenAccess() {
        if (
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE &&
                !LockscreenTrigger.canShowFullScreen(requireContext())
        ) {
            L.d("Opening full-screen notification access settings")
            val intent =
                Intent(
                    Settings.ACTION_MANAGE_APP_USE_FULL_SCREEN_INTENT,
                    Uri.parse("package:${BuildConfig.APPLICATION_ID}"),
                )
            runCatching { startActivity(intent) }
                .onFailure { L.e("Unable to open full-screen intent settings: $it") }
        }
    }

    private fun updateLockscreenSummary() {
        val preference =
            findPreference<SwitchPreferenceCompat>(getString(R.string.set_key_lockscreen_player))
                ?: return
        val missingAccess =
            preference.isChecked && !LockscreenTrigger.canShowFullScreen(requireContext())
        preference.setSummary(
            if (missingAccess) R.string.set_lockscreen_player_permission
            else R.string.set_lockscreen_player_desc
        )
    }
}
