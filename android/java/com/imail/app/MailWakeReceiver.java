package com.imail.app;

import android.app.AlarmManager;
import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.os.Build;
import android.os.PowerManager;
import android.os.SystemClock;
import android.util.Log;
import org.json.JSONArray;
import org.json.JSONObject;
import java.util.HashSet;
import static com.imail.app.Engine.*;

public final class MailWakeReceiver extends BroadcastReceiver {
    private static final String ACTION_WAKE = "com.imail.app.ACTION_WAKE_SYNC";
    private static final int REQUEST_CODE = 2001;
    private static final long FG_INTERVAL_MS = 60L * 1000L;
    private static final long BG_INTERVAL_MS = 90L * 1000L;
    private static final long TIMEOUT_MS = 35L * 1000L;

    private static int nextRequest = 200000;
    private static int activeRequest;
    private static final HashSet<String> pending = new HashSet<>();
    private static PendingResult activeResult;
    private static PowerManager.WakeLock activeLock;
    private static Runnable timeoutTask;

    static void schedule(Context context, long delayMs) {
        AlarmManager alarm = context.getSystemService(AlarmManager.class);
        if (alarm == null) return;
        PendingIntent pi = pendingIntent(context);
        long triggerAt = SystemClock.elapsedRealtime() + Math.max(15_000L, delayMs);
        try {
            if (Build.VERSION.SDK_INT >= 23) {
                alarm.setAndAllowWhileIdle(AlarmManager.ELAPSED_REALTIME_WAKEUP, triggerAt, pi);
            } else {
                alarm.set(AlarmManager.ELAPSED_REALTIME_WAKEUP, triggerAt, pi);
            }
        } catch (Exception e) {
            Log.w("iMail", "MailWakeReceiver schedule failed: " + e);
        }
    }

    static void cancel(Context context) {
        AlarmManager alarm = context.getSystemService(AlarmManager.class);
        if (alarm != null) alarm.cancel(pendingIntent(context));
    }

    private static PendingIntent pendingIntent(Context context) {
        Intent intent = new Intent(context, MailWakeReceiver.class).setAction(ACTION_WAKE);
        return PendingIntent.getBroadcast(context, REQUEST_CODE, intent,
            PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
    }

    static void onSyncEvent(JSONObject event) {
        if (activeRequest == 0 || activeRequest != event.optInt("request")) return;
        pending.remove(str(event, "id"));
        if (pending.isEmpty()) finishActive();
    }

    @Override public void onReceive(Context context, Intent intent) {
        Log.i("iMail", "MailWakeReceiver triggered: " + (intent == null ? "null" : intent.getAction()));
        if (startupError != null || !hasEnabledAccounts()) {
            cancel(context);
            return;
        }
        MailCheckJobService.schedule(context);
        schedule(context, SyncService.running ? FG_INTERVAL_MS : BG_INTERVAL_MS);

        PendingResult result = goAsync();
        PowerManager pm = context.getSystemService(PowerManager.class);
        PowerManager.WakeLock lock = pm == null ? null : pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "iMail:BgSync");
        if (lock != null) {
            lock.setReferenceCounted(false);
            try { lock.acquire(TIMEOUT_MS + 5_000L); } catch (Exception ignored) { }
        }

        finishActive();
        activeResult = result;
        activeLock = lock;
        int requestId = ++nextRequest;
        activeRequest = requestId;
        pending.clear();
        JSONArray accounts = array(state, "accounts");
        for (int i = 0; i < accounts.length(); i++) {
            JSONObject a = item(accounts, i);
            if (a.optBoolean("enabled")) pending.add(str(a, "id"));
        }
        if (pending.isEmpty()) {
            finishActive();
            return;
        }
        timeoutTask = () -> {
            if (activeRequest == requestId) finishActive();
        };
        MAIN.postDelayed(timeoutTask, TIMEOUT_MS);
        rpc(COMMANDS, "sync", object("request", requestId), (value, error) -> {
            if (activeRequest != requestId) return;
            if (error != null || (value instanceof JSONArray && ((JSONArray) value).length() == 0)) {
                finishActive();
            }
        });
    }

    private static void finishActive() {
        if (timeoutTask != null) {
            MAIN.removeCallbacks(timeoutTask);
            timeoutTask = null;
        }
        pending.clear();
        activeRequest = 0;
        if (activeLock != null) {
            try { if (activeLock.isHeld()) activeLock.release(); } catch (Exception ignored) { }
            activeLock = null;
        }
        if (activeResult != null) {
            try { activeResult.finish(); } catch (Exception ignored) { }
            activeResult = null;
        }
    }
}
