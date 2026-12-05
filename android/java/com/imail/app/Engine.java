package com.imail.app;

import android.Manifest;
import android.app.*;
import android.content.*;
import android.content.pm.PackageManager;
import android.graphics.*;
import android.graphics.drawable.Drawable;
import android.media.AudioAttributes;
import android.media.AudioManager;
import android.provider.Settings;
import android.net.Uri;
import android.os.*;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import org.json.*;
import java.io.*;
import java.net.*;
import java.nio.charset.StandardCharsets;
import java.security.KeyStore;
import java.util.Arrays;
import java.util.concurrent.*;
import javax.crypto.*;
import javax.crypto.spec.GCMParameterSpec;

public final class Engine extends Application {
    static final Handler MAIN = new Handler(Looper.getMainLooper());
    static final ExecutorService WORK = Executors.newFixedThreadPool(4);
    static final ExecutorService COMMANDS = Executors.newSingleThreadExecutor();
    static final ExecutorService READER = Executors.newSingleThreadExecutor();
    static final String MAIL_CHANNEL = "new-mail";
    static final String SERVICE_CHANNEL = "mail-sync";
    static final String[] SOUNDS = {"gmail", "outlook", "apple_mail", "teams", "google_pizzicato", "system"};
    static Engine instance;
    static MainActivity activity;
    static JSONObject state = new JSONObject();
    static String startupError;
    static boolean coldStartSyncPending;
    private static final String KEY_ALIAS = "iMail-vault-aes";
    private static native byte[] nativeRequest(byte[] payload);

    @Override public void onCreate() {
        super.onCreate();
        instance = this;
        try {
            System.loadLibrary("imail_android");
            call("init", object("path", new File(getFilesDir(), "mail").getAbsolutePath()));
            refreshState();
            coldStartSyncPending = true;
        } catch (Exception | UnsatisfiedLinkError e) {
            startupError = e.getMessage();
        }
    }

    static JSONObject object(Object... pairs) {
        JSONObject object = new JSONObject();
        try {
            for (int i = 0; i < pairs.length; i += 2) object.put((String) pairs[i], pairs[i + 1]);
        } catch (JSONException e) { throw new IllegalArgumentException(e); }
        return object;
    }

    static JSONObject obj(JSONObject parent, String key) {
        JSONObject object = parent.optJSONObject(key);
        return object == null ? new JSONObject() : object;
    }

    static JSONArray array(JSONObject parent, String key) {
        JSONArray items = parent.optJSONArray(key);
        return items == null ? new JSONArray() : items;
    }

    static JSONObject item(JSONArray array, int index) {
        JSONObject object = array.optJSONObject(index);
        return object == null ? new JSONObject() : object;
    }

    static String str(JSONObject object, String key) {
        return object.isNull(key) ? "" : object.optString(key, "");
    }

    static Object call(String op, JSONObject data) throws Exception {
        data.put("op", op);
        byte[] output = nativeRequest(data.toString().getBytes(StandardCharsets.UTF_8));
        if (output == null) throw new IOException("iMail native bridge returned no response");
        JSONObject response = new JSONObject(new String(output, StandardCharsets.UTF_8));
        if (response.has("error")) throw new IOException(response.getString("error"));
        return response.opt("data");
    }

    static JSONObject refreshState() throws Exception {
        state = (JSONObject) call("state", object());
        return state;
    }

    static JSONObject settings() { return obj(state, "settings"); }
    static boolean zh() { return !"EnUs".equals(str(settings(), "locale")); }
    static String t(String zh, String en) { return zh() ? zh : en; }

    static void rpc(Executor executor, String op, JSONObject data, Result result) {
        executor.execute(() -> {
            Object response = null;
            String error = null;
            try { response = call(op, data); }
            catch (Exception e) { error = e.getMessage(); }
            final Object value = response;
            final String message = error;
            MAIN.post(() -> result.accept(value, message));
        });
    }

    interface Result { void accept(Object value, String error); }

    static synchronized byte[] vault(String id, byte[] input, boolean encrypt) throws Exception {
        KeyStore store = KeyStore.getInstance("AndroidKeyStore");
        store.load(null);
        if (!store.containsAlias(KEY_ALIAS)) {
            if (!encrypt) throw new IllegalStateException("Android credential key is missing");
            KeyGenerator generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore");
            generator.init(new KeyGenParameterSpec.Builder(KEY_ALIAS,
                KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256).build());
            generator.generateKey();
        }
        SecretKey key = (SecretKey) store.getKey(KEY_ALIAS, null);
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        if (encrypt) {
            cipher.init(Cipher.ENCRYPT_MODE, key);
            cipher.updateAAD(id.getBytes(StandardCharsets.UTF_8));
            byte[] iv = cipher.getIV();
            byte[] ciphertext = cipher.doFinal(input);
            ByteArrayOutputStream output = new ByteArrayOutputStream();
            output.write(iv);
            output.write(ciphertext);
            return output.toByteArray();
        }
        if (input.length < 28) throw new IOException("Invalid credential record");
        cipher.init(Cipher.DECRYPT_MODE, key, new GCMParameterSpec(128, Arrays.copyOf(input, 12)));
        cipher.updateAAD(id.getBytes(StandardCharsets.UTF_8));
        return cipher.doFinal(input, 12, input.length - 12);
    }

    static byte[] http(byte[] input) throws Exception {
        JSONObject request = new JSONObject(new String(input, StandardCharsets.UTF_8));
        URL url = new URL(request.getString("url"));
        if (!"https".equals(url.getProtocol())) throw new IOException("HTTPS required");
        HttpURLConnection connection = (HttpURLConnection) url.openConnection();
        connection.setConnectTimeout(request.getInt("timeout"));
        connection.setReadTimeout(request.getInt("timeout"));
        connection.setInstanceFollowRedirects(false);
        connection.setRequestMethod(request.getString("method"));
        JSONArray headers = request.getJSONArray("headers");
        for (int i = 0; i < headers.length(); i++) {
            JSONArray pair = headers.getJSONArray(i);
            connection.setRequestProperty(pair.getString(0), pair.getString(1));
        }
        try {
            if (!request.isNull("body")) {
                byte[] body = request.getString("body").getBytes(StandardCharsets.UTF_8);
                connection.setDoOutput(true);
                connection.setFixedLengthStreamingMode(body.length);
                try (OutputStream stream = connection.getOutputStream()) { stream.write(body); }
            }
            int status = connection.getResponseCode();
            ByteArrayOutputStream output = new ByteArrayOutputStream();
            output.write(status >> 8);
            output.write(status & 255);
            try (InputStream stream = status >= 400 ? connection.getErrorStream() : connection.getInputStream()) {
                if (stream == null) return output.toByteArray();
                byte[] buffer = new byte[4096];
                int limit = request.getInt("limit");
                int n;
                while ((n = stream.read(buffer)) != -1) {
                    if (output.size() + n > limit + 2) throw new IOException("HTTPS response too large");
                    output.write(buffer, 0, n);
                }
            }
            return output.toByteArray();
        } finally { connection.disconnect(); }
    }

    static byte[] dispatch(byte[] input) throws JSONException {
        JSONObject event = new JSONObject(new String(input, StandardCharsets.UTF_8));
        MAIN.post(() -> {
            switch (str(event, "event")) {
                case "browser":
                    if (activity != null) OAuthDialog.show(activity, str(event, "url"));
                    break;
                case "mail":
                    deliver(array(event, "notices"));
                    if (activity != null) activity.coreChanged();
                    break;
                case "changed":
                    if (activity != null) activity.coreChanged();
                    break;
                case "sync":
                    if (activity != null) activity.syncCompleted(event);
                    MailCheckJobService.onSyncEvent(event);
                    MailWakeReceiver.onSyncEvent(event);
                    break;
                default: break;
            }
        });
        return new byte[0];
    }

    static boolean notificationPermission() {
        return Build.VERSION.SDK_INT < 33 ||
            instance.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED;
    }

    static void channels() {
        if (Build.VERSION.SDK_INT < 26) return;
        NotificationManager manager = instance.getSystemService(NotificationManager.class);
        NotificationChannel sync = new NotificationChannel(SERVICE_CHANNEL, t("后台收信", "Background mail"), NotificationManager.IMPORTANCE_LOW);
        sync.setShowBadge(false);
        manager.createNotificationChannel(sync);
    }

    static Notification.Builder notification(String channel) {
        return Build.VERSION.SDK_INT >= 26 ? new Notification.Builder(instance, channel) : new Notification.Builder(instance);
    }

    static PendingIntent openMail(String id) {
        Intent intent = new Intent(instance, MainActivity.class)
            .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_SINGLE_TOP)
            .putExtra("message", id);
        return PendingIntent.getActivity(instance, id.hashCode(), intent,
            PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
    }

    static String mailChannel(String sound) {
        String tone = Arrays.asList(SOUNDS).contains(sound) ? sound : "silent";
        String id = MAIL_CHANNEL + "-" + tone;
        if (Build.VERSION.SDK_INT >= 26) {
            NotificationManager manager = instance.getSystemService(NotificationManager.class);
            NotificationChannel legacy = manager.getNotificationChannel(MAIL_CHANNEL);
            if (legacy != null && legacy.getImportance() == NotificationManager.IMPORTANCE_NONE) return MAIL_CHANNEL;
            if (manager.getNotificationChannel(id) == null) {
                String name = t("新邮件", "New mail") + " · " + tone;
                NotificationChannel channel = new NotificationChannel(id, name,
                    legacy == null ? NotificationManager.IMPORTANCE_HIGH : legacy.getImportance());
                channel.setSound(soundUri(sound), new AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_MEDIA).setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION).build());
                manager.createNotificationChannel(channel);
            }
        }
        return id;
    }

    static Uri soundUri(String sound) {
        if ("system".equals(sound)) return Settings.System.DEFAULT_NOTIFICATION_URI;
        if (!Arrays.asList(SOUNDS).contains(sound)) return null;
        return Uri.parse("android.resource://" + instance.getPackageName() + "/raw/" + sound);
    }

    static String selectedSound() {
        if (!settings().optBoolean("notification_sound_enabled", true)) return "";
        String sound = str(settings(), "notification_sound_id");
        return Arrays.asList(SOUNDS).contains(sound) ? sound : SOUNDS[0];
    }

    static void postMail(JSONObject item, String sound, boolean preview) {
        NotificationManager manager = instance.getSystemService(NotificationManager.class);
        if (!notificationPermission() || (Build.VERSION.SDK_INT >= 24 && !manager.areNotificationsEnabled())) return;
        String id = str(item, "id");
        String from = str(item, "from");
        if (from.isEmpty()) from = str(item, "address");
        String snippet = str(item, "snippet");
        String provider = resolveAccountProvider(str(item, "provider"), str(item, "account"));
        int brandColor = providerBrandColor(provider);
        Notification.Builder builder = notification(mailChannel(sound)).setSmallIcon(R.drawable.ic_mail)
            .setColor(brandColor).setContentTitle(str(item, "subject")).setContentText(from + " · " + snippet)
            .setStyle(new Notification.BigTextStyle().bigText(snippet))
            .setContentIntent(openMail(id)).setAutoCancel(true).setVisibility(Notification.VISIBILITY_PRIVATE)
            .setCategory(Notification.CATEGORY_EMAIL).setPriority(Notification.PRIORITY_HIGH);
        if (Build.VERSION.SDK_INT < 26) builder.setSound(soundUri(sound), AudioManager.STREAM_MUSIC);
        Bitmap badge = providerNotificationBitmap(provider);
        if (badge != null) builder.setLargeIcon(badge);
        if (preview && Build.VERSION.SDK_INT >= 26) builder.setTimeoutAfter(10000);
        manager.notify(preview ? "preview" : "mail:" + id, 2, builder.build());
    }

    static String resolveAccountProvider(String explicit, String accountEmail) {
        if (!explicit.isEmpty()) return explicit;
        JSONArray accounts = array(state, "accounts");
        if (!accountEmail.isEmpty()) {
            for (int i = 0; i < accounts.length(); i++) {
                JSONObject a = item(accounts, i);
                if (accountEmail.equalsIgnoreCase(str(a, "email"))) {
                    String p = str(a, "provider");
                    if (!p.isEmpty()) return p;
                }
            }
            String lower = accountEmail.toLowerCase(java.util.Locale.ROOT);
            if (lower.endsWith("@gmail.com") || lower.endsWith("@googlemail.com")) return "Gmail";
            if (lower.endsWith("@qq.com") || lower.endsWith("@foxmail.com")) return "QqMail";
            if (lower.endsWith("@outlook.com") || lower.endsWith("@hotmail.com") || lower.endsWith("@live.com") || lower.endsWith("@msn.com")) return "Outlook";
            if (lower.endsWith("@163.com") || lower.endsWith("@126.com") || lower.endsWith("@yeah.net")) return "NetEase163";
            if (lower.endsWith("@icloud.com") || lower.endsWith("@me.com") || lower.endsWith("@mac.com")) return "ICloud";
        }
        for (int i = 0; i < accounts.length(); i++) {
            JSONObject a = item(accounts, i);
            if (a.optBoolean("enabled")) {
                String p = str(a, "provider");
                if (!p.isEmpty()) return p;
            }
        }
        return "CustomImap";
    }

    static int providerBrandColor(String provider) {
        switch (provider) {
            case "Gmail": return 0xffea4335;
            case "QqMail": return 0xff12b7f5;
            case "Outlook": return 0xff0078d4;
            case "NetEase163": return 0xffd93025;
            case "ICloud": return 0xff111111;
            case "ChinaMobile139": return 0xff0085d0;
            default: return 0xff168a5b;
        }
    }

    static int providerDrawable(String provider) {
        switch (provider) {
            case "Gmail": return R.drawable.provider_google;
            case "Outlook": return R.drawable.provider_outlook;
            case "QqMail": return R.drawable.provider_qq;
            case "NetEase163": return R.drawable.provider_netease;
            case "ICloud": return R.drawable.provider_icloud;
            case "ChinaMobile139": return R.drawable.provider_china_mobile;
            default: return R.drawable.provider_imap;
        }
    }

    static Bitmap providerNotificationBitmap(String provider) {
        int size = 192;
        float radius = size * 0.24f;
        int inset = Math.round(size * 0.22f);
        Bitmap bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
        Canvas canvas = new Canvas(bitmap);
        Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
        paint.setColor(providerBrandColor(provider));
        canvas.drawRoundRect(new RectF(0, 0, size, size), radius, radius, paint);
        Drawable icon = instance.getDrawable(providerDrawable(provider));
        if (icon != null) {
            icon = icon.mutate();
            icon.setColorFilter(Color.WHITE, PorterDuff.Mode.SRC_IN);
            icon.setBounds(inset, inset, size - inset, size - inset);
            icon.draw(canvas);
        }
        return bitmap;
    }

    private static void deliver(JSONArray items) {
        if (!settings().optBoolean("notifications_enabled", true)) return;
        for (int i = 0; i < items.length(); i++) postMail(item(items, i), selectedSound(), false);
    }

    static boolean hasEnabledAccounts() {
        JSONArray accounts = array(state, "accounts");
        for (int i = 0; i < accounts.length(); i++)
            if (item(accounts, i).optBoolean("enabled")) return true;
        return false;
    }

    static void manageBackground(Context context) {
        Intent intent = new Intent(context, SyncService.class);
        if (hasEnabledAccounts()) {
            MailCheckJobService.schedule(context);
            MailWakeReceiver.schedule(context, 60_000L);
            if (activity == null || !activity.isVisible || SyncService.running) return;
            try {
                if (Build.VERSION.SDK_INT >= 26) context.startForegroundService(intent);
                else context.startService(intent);
            } catch (IllegalStateException | SecurityException ignored) { }
        } else {
            MailCheckJobService.cancel(context);
            MailWakeReceiver.cancel(context);
            context.stopService(intent);
        }
    }
}
