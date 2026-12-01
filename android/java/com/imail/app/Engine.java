package com.imail.app;

import android.Manifest;
import android.app.*;
import android.content.*;
import android.content.pm.PackageManager;
import android.graphics.BitmapFactory;
import android.media.AudioAttributes;
import android.media.MediaPlayer;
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
    static final String MAIL_CHANNEL = "new-mail";
    static final String SERVICE_CHANNEL = "mail-sync";
    static final String[] SOUNDS = {"gmail", "outlook", "apple_mail", "teams", "google_pizzicato"};
    static Engine instance;
    static MainActivity activity;
    static JSONObject state = new JSONObject();
    static String startupError;
    private static final String KEY_ALIAS = "iMail-vault-aes";
    private static MediaPlayer player;
    private static native byte[] nativeRequest(byte[] payload);

    @Override public void onCreate() {
        super.onCreate();
        instance = this;
        try {
            System.loadLibrary("imail_android");
            call("init", object("path", new File(getFilesDir(), "mail").getAbsolutePath()));
            refreshState();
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
                    if (activity != null) activity.openBrowser(str(event, "url"));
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
        NotificationChannel mail = new NotificationChannel(MAIL_CHANNEL, t("新邮件", "New mail"), NotificationManager.IMPORTANCE_HIGH);
        mail.setSound(null, null);
        manager.createNotificationChannel(mail);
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

    private static void deliver(JSONArray items) {
        JSONObject settings = settings();
        boolean sounded = false;
        if (settings.optBoolean("notifications_enabled", true) && notificationPermission()) {
            channels();
            NotificationManager notifications = instance.getSystemService(NotificationManager.class);
            if (Build.VERSION.SDK_INT < 24 || notifications.areNotificationsEnabled()) {
                NotificationChannel channel = Build.VERSION.SDK_INT >= 26 ? notifications.getNotificationChannel(MAIL_CHANNEL) : null;
                if (channel == null || channel.getImportance() != NotificationManager.IMPORTANCE_NONE) {
                    for (int i = 0; i < items.length(); i++) {
                        JSONObject item = item(items, i);
                        String id = str(item, "id");
                        String subject = str(item, "subject");
                        String from = str(item, "from");
                        if (from.isEmpty()) from = str(item, "address");
                        Notification.Builder builder = notification(MAIL_CHANNEL).setSmallIcon(R.drawable.ic_mail)
                            .setColor(0xff168a5b).setContentTitle(subject).setContentText(from + " · " + str(item, "snippet"))
                            .setStyle(new Notification.BigTextStyle().bigText(str(item, "snippet")))
                            .setContentIntent(openMail(id)).setAutoCancel(true).setVisibility(Notification.VISIBILITY_PRIVATE)
                            .setCategory(Notification.CATEGORY_EMAIL).setPriority(Notification.PRIORITY_HIGH);
                        String avatar = str(item, "avatar");
                        if (!avatar.isEmpty()) builder.setLargeIcon(BitmapFactory.decodeFile(avatar));
                        notifications.notify("mail:" + id, 2, builder.build());
                    }
                    if (items.length() > 0 && settings.optBoolean("notification_sound_enabled", true)) {
                        playSound(str(settings, "notification_sound_id"), settings.optInt("notification_sound_volume", 50));
                        sounded = true;
                    }
                }
            }
        }
        if (activity != null && activity.isVisible && settings.optBoolean("desktop_notification_enabled", true)
            && items.length() > 0) {
            JSONObject latest = item(items, items.length() - 1);
            activity.mailBanner(str(latest, "subject"), str(latest, "from"), str(latest, "id"));
            if (!sounded && settings.optBoolean("desktop_notification_sound_enabled", true))
                playSound(str(settings, "notification_sound_id"), settings.optInt("notification_sound_volume", 50));
        }
    }

    static void playSound(String id, int volume) {
        if (volume <= 0) return;
        boolean found = Arrays.asList(SOUNDS).contains(id);
        if (!found) id = "gmail";
        if (player != null) { player.release(); player = null; }
        try (android.content.res.AssetFileDescriptor file = instance.getAssets().openFd("sounds/" + id + ".wav")) {
            MediaPlayer sound = new MediaPlayer();
            player = sound;
            sound.setAudioAttributes(new AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_NOTIFICATION)
                .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION).build());
            sound.setDataSource(file.getFileDescriptor(), file.getStartOffset(), file.getLength());
            float gain = Math.min(volume, 100) / 100f;
            sound.setVolume(gain, gain);
            sound.setOnCompletionListener(p -> { if (player == p) { p.release(); player = null; } });
            sound.setOnPreparedListener(MediaPlayer::start);
            sound.prepareAsync();
        } catch (Exception ignored) {
            if (player != null) { player.release(); player = null; }
        }
    }

    static void manageBackground(Context context) {
        JSONArray accounts = array(state, "accounts");
        boolean hasEnabled = false;
        for (int i = 0; i < accounts.length(); i++) hasEnabled |= item(accounts, i).optBoolean("enabled");
        Intent intent = new Intent(context, SyncService.class);
        if (settings().optBoolean("minimize_to_tray_on_close") && hasEnabled) {
            try {
                if (Build.VERSION.SDK_INT >= 26) context.startForegroundService(intent);
                else context.startService(intent);
            } catch (IllegalStateException | SecurityException ignored) { }
        } else {
            context.stopService(intent);
        }
    }
}
