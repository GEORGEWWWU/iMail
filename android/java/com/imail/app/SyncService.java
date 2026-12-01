package com.imail.app;

import android.app.*;
import android.content.Intent;
import android.os.IBinder;
import static com.imail.app.Engine.*;

public final class SyncService extends Service {
    static boolean running;

    @Override public void onDestroy() {
        running = false;
        super.onDestroy();
    }

    @Override public int onStartCommand(Intent intent, int flags, int id) {
        running = true;
        channels();
        startForeground(1, notification(SERVICE_CHANNEL)
            .setSmallIcon(R.drawable.ic_mail).setContentTitle("iMail")
            .setContentText(t("正在后台接收邮件", "Receiving mail in the background"))
            .setContentIntent(openMail("")).setOngoing(true).setShowWhen(false).build());
        if (startupError != null || !hasEnabledAccounts()) {
            stopSelf(id);
            return START_NOT_STICKY;
        }
        MailWakeReceiver.schedule(this, 60_000L);
        rpc(COMMANDS, "resume", object(), (result, error) -> {
            if (error != null) stopSelf(id);
        });
        return START_STICKY;
    }

    @Override public IBinder onBind(Intent intent) { return null; }

    @Override public void onTaskRemoved(Intent rootIntent) {
        super.onTaskRemoved(rootIntent);
        if (startupError == null && hasEnabledAccounts()) {
            MailCheckJobService.schedule(this);
            MailWakeReceiver.schedule(this, 15_000L);
            rpc(COMMANDS, "resume", object(), (result, error) -> { });
        }
    }
}
