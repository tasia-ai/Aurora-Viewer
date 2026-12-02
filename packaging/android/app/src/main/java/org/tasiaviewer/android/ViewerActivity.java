package org.tasiaviewer.android;

import android.app.NativeActivity;
import android.os.Bundle;

/** Tracks this process's activity, including the interval before onCreate. */
public final class ViewerActivity extends NativeActivity {
    // Both activities' lifecycle and launch callbacks run on the main thread.
    private static boolean launchPending;
    private static boolean alive;

    static boolean isRunningOrStarting() {
        return launchPending || alive;
    }

    static void markLaunchPending() {
        launchPending = true;
    }

    @Override public void onCreate(Bundle state) {
        launchPending = false;
        alive = true;
        // Android may recreate the activity directly after process death,
        // bypassing the launcher. Record that attempt before NativeActivity
        // loads its library, too.
        StartupActivity.writeMarker(this);
        super.onCreate(state);
    }

    @Override protected void onDestroy() {
        try {
            super.onDestroy();
        } finally {
            alive = false;
            launchPending = false;
        }
    }
}
