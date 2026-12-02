package org.tasiaviewer.android;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Intent;
import android.os.Bundle;
import android.util.Log;
import java.io.File;

/** Reports an incomplete native startup without reading viewer data or logs. */
public final class StartupActivity extends Activity {
    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        File marker = new File(getFilesDir(), "startup-status");
        if (!marker.exists()) {
            launchViewer();
            return;
        }
        // Clear only on an explicit retry. Cancel leaves the explanation for
        // the next launch; neither path reads or exports the private log.
        new AlertDialog.Builder(this)
            .setTitle(R.string.startup_failure_title)
            .setMessage(R.string.startup_failure_message)
            .setPositiveButton(R.string.startup_retry, (dialog, which) -> {
                if (!marker.delete()) {
                    Log.w("TasiaStartup", "Could not clear startup marker");
                }
                launchViewer();
            })
            .setNegativeButton(android.R.string.cancel, (dialog, which) -> finish())
            .setOnCancelListener(dialog -> finish())
            .show();
    }

    private void launchViewer() {
        startActivity(new Intent(this, android.app.NativeActivity.class));
        finish();
    }
}
