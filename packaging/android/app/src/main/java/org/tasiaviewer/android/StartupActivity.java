package org.tasiaviewer.android;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Intent;
import android.os.Bundle;
import android.util.Log;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;

/** Reports an incomplete native startup without reading viewer data or logs. */
public final class StartupActivity extends Activity {
    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        File marker = new File(getFilesDir(), "startup-status");
        // Relaunch brings the existing NativeActivity forward, even while its
        // first frame is pending. A marker from that live attempt is not a
        // previous failure.
        if (ViewerActivity.isRunningOrStarting()) {
            bringViewerForward();
            return;
        }
        if (!marker.exists()) {
            startViewer();
            return;
        }
        // Cancel leaves the explanation for the next launch; neither path
        // reads or exports the private log.
        new AlertDialog.Builder(this)
            .setTitle(R.string.startup_failure_title)
            .setMessage(R.string.startup_failure_message)
            .setPositiveButton(R.string.startup_retry, (dialog, which) -> {
                startViewer();
            })
            .setNegativeButton(android.R.string.cancel, (dialog, which) -> finish())
            .setOnCancelListener(dialog -> finish())
            .show();
    }

    private void startViewer() {
        // This precedes NativeActivity construction and native library load.
        // Only a fixed stage goes on disk; never exception or account data.
        writeMarker(this);
        ViewerActivity.markLaunchPending();
        bringViewerForward();
    }

    static void writeMarker(Activity activity) {
        try (FileOutputStream stream = new FileOutputStream(new File(activity.getFilesDir(), "startup-status"))) {
            stream.write("launching".getBytes(StandardCharsets.US_ASCII));
            stream.getFD().sync();
        } catch (IOException error) {
            Log.w("TasiaStartup", "Could not write startup marker");
        }
    }

    private void bringViewerForward() {
        Intent intent = new Intent(this, ViewerActivity.class);
        intent.addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_SINGLE_TOP);
        startActivity(intent);
        finish();
    }
}
