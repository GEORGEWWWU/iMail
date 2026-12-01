package com.imail.app;

import android.app.job.JobInfo;
import android.app.job.JobParameters;
import android.app.job.JobScheduler;
import android.app.job.JobService;
import android.content.ComponentName;
import android.content.Context;
import org.json.JSONArray;
import org.json.JSONObject;
import java.util.HashSet;
import static com.imail.app.Engine.*;

public final class MailCheckJobService extends JobService {
    private static final int JOB_ID = 1001;
    private static final long PERIOD_MS = 15L * 60L * 1000L;
    private static final long TIMEOUT_MS = 35L * 1000L;
    private static MailCheckJobService active;
    private static int nextRequest = 100000;

    private JobParameters activeParams;
    private int activeRequest;
    private final HashSet<String> pending = new HashSet<>();
    private Runnable timeoutTask;

    static void schedule(Context context) {
        JobScheduler scheduler = context.getSystemService(JobScheduler.class);
        if (scheduler == null) return;
        for (JobInfo existing : scheduler.getAllPendingJobs()) {
            if (existing.getId() == JOB_ID) return;
        }
        ComponentName service = new ComponentName(context, MailCheckJobService.class);
        try {
            JobInfo info = new JobInfo.Builder(JOB_ID, service)
                .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY)
                .setPeriodic(PERIOD_MS)
                .setPersisted(true)
                .build();
            int res = scheduler.schedule(info);
            android.util.Log.i("iMail", "MailCheckJobService persisted schedule result=" + res);
            if (res == JobScheduler.RESULT_SUCCESS) return;
        } catch (Exception e) {
            android.util.Log.w("iMail", "MailCheckJobService persisted schedule failed: " + e);
        }
        try {
            JobInfo fallback = new JobInfo.Builder(JOB_ID, service)
                .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY)
                .setPeriodic(PERIOD_MS)
                .build();
            int res = scheduler.schedule(fallback);
            android.util.Log.i("iMail", "MailCheckJobService fallback schedule result=" + res);
        } catch (Exception e) {
            android.util.Log.w("iMail", "MailCheckJobService fallback schedule failed: " + e);
        }
    }

    static void cancel(Context context) {
        JobScheduler scheduler = context.getSystemService(JobScheduler.class);
        if (scheduler != null) scheduler.cancel(JOB_ID);
    }

    static void onSyncEvent(JSONObject event) {
        MailCheckJobService service = active;
        if (service != null) service.handleSyncEvent(event);
    }

    @Override public boolean onStartJob(JobParameters params) {
        if (startupError != null || !hasEnabledAccounts()) return false;
        active = this;
        activeParams = params;
        int requestId = ++nextRequest;
        activeRequest = requestId;
        pending.clear();
        JSONArray accounts = array(state, "accounts");
        for (int i = 0; i < accounts.length(); i++) {
            JSONObject a = item(accounts, i);
            if (a.optBoolean("enabled")) pending.add(str(a, "id"));
        }
        if (pending.isEmpty()) {
            cleanup();
            return false;
        }
        timeoutTask = () -> {
            if (active == this && activeRequest == requestId) finish(false);
        };
        MAIN.postDelayed(timeoutTask, TIMEOUT_MS);
        rpc(COMMANDS, "sync", object("request", requestId), (value, error) -> {
            if (active != this || activeRequest != requestId) return;
            if (error != null || (value instanceof JSONArray && ((JSONArray) value).length() == 0)) {
                finish(false);
            }
        });
        return true;
    }

    @Override public boolean onStopJob(JobParameters params) {
        cleanup();
        return true;
    }

    private void handleSyncEvent(JSONObject event) {
        if (activeRequest != event.optInt("request")) return;
        pending.remove(str(event, "id"));
        if (pending.isEmpty()) finish(false);
    }

    private void finish(boolean reschedule) {
        JobParameters params = activeParams;
        cleanup();
        if (params != null) jobFinished(params, reschedule);
    }

    private void cleanup() {
        if (timeoutTask != null) {
            MAIN.removeCallbacks(timeoutTask);
            timeoutTask = null;
        }
        pending.clear();
        activeParams = null;
        activeRequest = 0;
        if (active == this) active = null;
    }
}
