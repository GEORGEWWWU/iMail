package com.imail.app;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import static com.imail.app.Engine.*;

public final class BootReceiver extends BroadcastReceiver {
    @Override public void onReceive(Context context, Intent intent) {
        if (Intent.ACTION_BOOT_COMPLETED.equals(intent.getAction()) &&
            settings().optBoolean("auto_start_enabled") && startupError == null) {
            manageBackground(context);
        }
    }
}
