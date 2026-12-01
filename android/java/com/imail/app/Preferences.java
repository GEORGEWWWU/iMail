package com.imail.app;

import android.content.Intent;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.RectF;
import android.text.InputType;
import android.view.*;
import android.widget.*;
import org.json.*;
import static com.imail.app.Engine.*;

final class Preferences {
    private interface Toggle { void accept(boolean enabled); }

    private static final int EXPORT_DIAGNOSTICS = 487;
    private static final String RELEASES = "https://github.com/GEORGEWWWU/iMail/releases";

    static void show(MainActivity ui) {
        ui.page = "settings";
        ui.base();
        ui.toolbar(t("设置", "Settings"), ui::onBackPressed, null);
        LinearLayout content = ui.scroll(ui.root);
        ui.pad(content, 10, 4, 10, 16);
        JSONObject s = settings();
        JSONArray counts = array(state, "counts");
        LinearLayout stats = card(ui, content, t("收件概览", "Mail activity"));
        LinearLayout metrics = ui.row();
        stat(ui, metrics, t("账号", "Accounts"), array(state, "accounts").length());
        stat(ui, metrics, t("未读", "Unread"), counts.optInt(1));
        stat(ui, metrics, t("星标", "Starred"), counts.optInt(2));
        stat(ui, metrics, t("全部邮件", "All mail"), counts.optInt(3));
        stats.addView(metrics);
        TextView statistic = ui.label("", 13, ui.muted);
        stats.addView(statistic);
        rpc(COMMANDS, "stats", object(), (data, error) -> {
            if (error != null || !"settings".equals(ui.page) || !statistic.isAttachedToWindow()) return;
            JSONArray days = array((JSONObject) data, "days");
            int today = item(days, days.length() - 1).optInt("count"), week = 0;
            for (int i = Math.max(0, days.length() - 7); i < days.length(); i++) week += item(days, i).optInt("count");
            statistic.setText(t("今日收到 " + today + " 封 · 近 7 天 " + week + " 封", today + " today · " + week + " in 7 days"));
            Heatmap heatmap = new Heatmap(ui, days, statistic);
            stats.addView(heatmap, new LinearLayout.LayoutParams(-1, ui.dp(90)));
        });

        LinearLayout accounts = card(ui, content, t("邮箱账号", "Mailboxes"));
        row(ui, accounts, t("管理账号", "Manage accounts"), String.valueOf(array(state, "accounts").length()), () -> accounts(ui));
        row(ui, accounts, t("连接邮箱", "Connect mailbox"), "＋", () -> add(ui, null, null));
        row(ui, accounts, t("全部标为已读", "Mark all as read"), "", () ->
            ui.confirm(t("全部标为已读", "Mark all as read"), t("将所有账号的本地邮件标为已读。", "Mark local messages as read across all accounts."),
                t("标为已读", "Mark read"), () -> operation(ui, "read_all", object(), true)));

        LinearLayout appearance = card(ui, content, t("外观与阅读", "Appearance and reading"));
        String[] modes = {"Auto", "Light", "Dark"};
        String[] themes = {t("跟随系统", "System"), t("淡白浅色", "Light"), t("纯黑深色", "Dark")};
        String theme = str(s, "theme");
        int selected = "Dark".equals(theme) ? 2 : ("Light".equals(theme) ? 1 : 0);
        choiceRow(ui, appearance, t("主题", "Theme"), themes, selected,
            i -> patch(ui, "theme", modes[i], true));
        choiceRow(ui, appearance, t("语言", "Language"), new String[]{"简体中文", "English"}, zh() ? 0 : 1,
            i -> patch(ui, "locale", i == 0 ? "ZhCn" : "EnUs", true));
        toggle(ui, appearance, t("默认阻止远程图片", "Block remote images"), s.optBoolean("block_remote_images_by_default"),
            enabled -> patch(ui, "block_remote_images_by_default", enabled, false));
        toggle(ui, appearance, t("低性能模式", "Low performance mode"), s.optBoolean("low_performance_mode"),
            enabled -> patch(ui, "low_performance_mode", enabled, false));

        LinearLayout sync = card(ui, content, t("同步与通知", "Sync and notifications"));
        int[] poll = {15, 30, 60, 180};
        int checkedPoll = java.util.Arrays.binarySearch(poll, s.optInt("default_poll_interval_secs", 30));
        choiceRow(ui, sync, t("轮询兜底间隔", "Fallback polling interval"), new String[]{"15 s", "30 s", "60 s", "3 min"},
            checkedPoll < 0 ? 1 : checkedPoll, i -> patch(ui, "default_poll_interval_secs", poll[i], true));
        toggle(ui, sync, t("退出界面后继续收信", "Keep receiving in background"), s.optBoolean("minimize_to_tray_on_close"),
            enabled -> {
                patch(ui, "minimize_to_tray_on_close", enabled, false);
                if (enabled) ui.askNotificationPermission();
            });
        toggle(ui, sync, t("开机后启动后台收信", "Start receiving after boot"), s.optBoolean("auto_start_enabled"),
            enabled -> {
                JSONObject patch = enabled ? object("auto_start_enabled", true, "minimize_to_tray_on_close", true)
                    : object("auto_start_enabled", false);
                save(ui, patch, enabled);
            });
        toggle(ui, sync, t("系统新邮件通知", "System mail notifications"), s.optBoolean("notifications_enabled"),
            enabled -> { patch(ui, "notifications_enabled", enabled, false); if (enabled) ui.askNotificationPermission(); });
        toggle(ui, sync, t("应用内新邮件提醒", "In-app mail banners"), s.optBoolean("desktop_notification_enabled"),
            enabled -> patch(ui, "desktop_notification_enabled", enabled, false));
        toggle(ui, sync, t("应用内提示音", "In-app banner sound"), s.optBoolean("desktop_notification_sound_enabled"),
            enabled -> patch(ui, "desktop_notification_sound_enabled", enabled, false));
        toggle(ui, sync, t("系统通知提示音", "Play notification sound"), s.optBoolean("notification_sound_enabled"),
            enabled -> patch(ui, "notification_sound_enabled", enabled, false));
        String[] names = {"Gmail / Google", "Outlook", "Apple Mail", "Microsoft Chime", "Google Pizzicato"};
        String sound = str(s, "notification_sound_id");
        int i = java.util.Arrays.asList(SOUNDS).indexOf(sound);
        choiceRow(ui, sync, t("提示音", "Sound"), names, Math.max(i, 0), index -> {
            playSound(SOUNDS[index], settings().optInt("notification_sound_volume", 50));
            patch(ui, "notification_sound_id", SOUNDS[index], true);
        });
        LinearLayout volumeRow = ui.row();
        TextView volumeTitle = ui.label(t("音量", "Volume"), 13, ui.ink);
        volumeRow.addView(volumeTitle);
        int value = s.optInt("notification_sound_volume", 50);
        TextView percent = ui.label(value + "%", 12, ui.muted);
        FlatControls.Slider volume = new FlatControls.Slider(ui, t("音量", "Volume"), value, (progress, finished) -> {
            percent.setText(progress + "%");
            if (finished) patch(ui, "notification_sound_volume", progress, false);
        });
        volumeRow.addView(volume, new LinearLayout.LayoutParams(0, ui.dp(36), 1));
        percent.setGravity(Gravity.END | Gravity.CENTER_VERTICAL);
        volumeRow.addView(percent, new LinearLayout.LayoutParams(ui.dp(36), -2));
        sync.addView(volumeRow);
        row(ui, sync, t("预览新邮件提醒", "Preview new mail banner"), "", () -> {
            ui.mailBanner(t("这是一条新邮件提醒", "This is a new mail preview"), "iMail", "");
            if (settings().optBoolean("desktop_notification_sound_enabled"))
                playSound(str(settings(), "notification_sound_id"), settings().optInt("notification_sound_volume", 50));
        });

        LinearLayout maintenance = card(ui, content, t("数据与维护", "Data and maintenance"));
        row(ui, maintenance, t("本地数据库", "Local database"),
            android.text.format.Formatter.formatShortFileSize(ui, state.optLong("db_bytes")),
            () -> ui.messageBox(t("本地数据库", "Local database"), t("邮件、搜索索引和配置保存在 iMail 的应用私有目录。",
                "Messages, the search index and preferences are stored in the iMail app’s private directory.")));
        row(ui, maintenance, t("导出脱敏诊断", "Export redacted diagnostics"), "", () -> {
            Intent intent = new Intent(Intent.ACTION_CREATE_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE)
                .setType("application/json").putExtra(Intent.EXTRA_TITLE, "iMail-diagnostics.json");
            ui.startActivityForResult(intent, EXPORT_DIAGNOSTICS);
        });
        row(ui, maintenance, t("清理邮件缓存", "Clear mail cache"), "", () ->
            ui.confirm(t("清理邮件缓存", "Clear mail cache"), t("清除本地邮件及图片缓存。保留账号、凭据和设置。",
                "Clear local mail and image caches. Accounts, credentials and settings are retained."),
                t("清理", "Clear"), () -> operation(ui, "clear_cache", object(), true)));
        row(ui, maintenance, t("恢复默认", "Reset iMail"), "", () ->
            ui.confirm(t("恢复默认", "Reset iMail"), t("将清除所有本地邮箱账号、凭据、邮件和设置。",
                "This deletes all local accounts, credentials, messages and settings."), t("继续", "Continue"), () ->
                ui.confirm(t("确认清除本地数据", "Confirm local data deletion"), t("此操作无法撤销。", "This operation cannot be undone."),
                    t("清除全部数据", "Delete all local data"), () -> operation(ui, "reset", object(), true))));
        String version;
        try { version = ui.getPackageManager().getPackageInfo(ui.getPackageName(), 0).versionName; }
        catch (android.content.pm.PackageManager.NameNotFoundException ignored) { version = ""; }
        row(ui, maintenance, t("检查版本", "Check version"), "v" + version, () -> ui.openBrowser(RELEASES));
    }

    private static void stat(MainActivity ui, LinearLayout row, String name, int number) {
        LinearLayout cell = ui.column();
        ui.pad(cell, 1, 4, 3, 8);
        TextView count = ui.label(String.valueOf(number), 18, ui.ink);
        ui.bold(count);
        cell.addView(count);
        ui.gap(cell, 4);
        cell.addView(ui.label(name, 11, ui.muted));
        row.addView(cell, new LinearLayout.LayoutParams(0, -2, 1));
    }

    static void accounts(MainActivity ui) {
        ui.page = "accounts";
        ui.base();
        ui.toolbar(t("管理账号", "Manage accounts"), () -> show(ui),
            ui.icon(R.drawable.lucide_plus, t("连接邮箱", "Connect mailbox"), () -> add(ui, null, null)));
        LinearLayout content = ui.scroll(ui.root);
        ui.pad(content, 10, 4, 10, 16);
        JSONArray items = array(state, "accounts");
        if (items.length() == 0) {
            LinearLayout intro = card(ui, content, t("还没有连接的邮箱", "No connected mailboxes"));
            intro.addView(ui.action(t("连接邮箱账号", "Connect a mailbox"), ui.onAccent, ui.accent, () -> add(ui, null, null)));
        }
        for (int i = 0; i < items.length(); i++) {
            JSONObject account = item(items, i);
            String email = str(account, "email");
            LinearLayout box = card(ui, content, email);
            TextView status = ui.label(accountStatus(account), 14, ui.muted);
            box.addView(status);
            String error = obj(account, "sync_state").optString("Error");
            if (!error.isEmpty()) {
                ui.gap(box, 5);
                box.addView(ui.label(error, 13, ui.danger));
            }
            ui.gap(box, 5);
            toggle(ui, box, t("启用收信", "Enable syncing"), account.optBoolean("enabled"),
                enabled -> operation(ui, "account_enabled", object("id", str(account, "id"), "enabled", enabled), true));
            toggle(ui, box, t("新邮件通知", "New mail notifications"), account.optBoolean("notifications_enabled"),
                enabled -> operation(ui, "account_notices", object("id", str(account, "id"), "enabled", enabled), false));
            row(ui, box, t("账号操作", "Account actions"), "⋯", () -> accountMenu(ui, account));
        }
    }

    private static String accountStatus(JSONObject account) {
        switch (str(account, "sync_state")) {
            case "Syncing": return t("正在同步", "Syncing");
            case "ConnectedIdle": return t("已连接", "Connected");
            case "AuthExpired": return t("授权已失效，请重新连接", "Authorization expired. Reconnect the account.");
            case "Disabled": return t("已停用", "Disabled");
            default:
                return obj(account, "sync_state").has("Error") ? t("同步异常", "Sync issue") : t("待同步", "Waiting to sync");
        }
    }

    static void accountMenu(MainActivity ui, JSONObject account) {
        String id = str(account, "id"), email = str(account, "email");
        JSONArray pinned = array(settings(), "pinned_sidebar_accounts");
        JSONArray newPins = new JSONArray();
        boolean found = false;
        for (int i = 0; i < pinned.length(); i++) {
            if (id.equals(pinned.optString(i))) found = true;
            else newPins.put(pinned.optString(i));
        }
        if (!found) newPins.put(id);
        ui.choose(email, new String[]{t("复制邮箱地址", "Copy email address"),
            found ? t("取消置顶", "Unpin") : t("置顶邮箱", "Pin mailbox"),
            t("重新连接", "Reconnect"), t("标记此邮箱全部已读", "Mark this mailbox as read"),
            t("删除账号", "Remove account")}, index -> {
                switch (index) {
                    case 0: ui.copy(email); break;
                    case 1: patch(ui, "pinned_sidebar_accounts", newPins, false); break;
                    case 2: add(ui, str(account, "provider"), account); break;
                    case 3: operation(ui, "read_all", object("account", id), true); break;
                    case 4:
                        ui.confirm(t("删除账号", "Remove account"),
                            t("本机将移除此邮箱和它的缓存邮件。", "Remove this mailbox and its cached messages from this device."),
                            t("删除", "Remove"), () -> operation(ui, "delete_account", object("id", id), true));
                        break;
                }
            });
    }

    static void add(MainActivity ui, String provider, JSONObject prior) {
        String previous = ui.page;
        ui.page = "add";
        ui.base();
        Runnable back = () -> {
            if ("accounts".equals(previous)) accounts(ui);
            else if ("settings".equals(previous)) show(ui);
            else ui.select(ui.folder, ui.account);
        };
        ui.toolbar(t("连接邮箱", "Connect mailbox"), back, null);
        LinearLayout content = ui.scroll(ui.root);
        ui.pad(content, 10, 4, 10, 16);
        rpc(COMMANDS, "templates", object("zh", zh()), (value, error) -> {
            if (ui.isDestroyed() || !"add".equals(ui.page) || !content.isAttachedToWindow()) return;
            if (error != null) { ui.feedback(error); return; }
            JSONArray templates = (JSONArray) value;
            if (provider != null) {
                for (int i = 0; i < templates.length(); i++) {
                    JSONObject item = item(templates, i);
                    if (provider.equals(str(item, "id"))) {
                        form(ui, content, item, prior, back, templates);
                        return;
                    }
                }
            }
            providers(ui, content, templates, back);
        });
    }

    private static void providers(MainActivity ui, LinearLayout content, JSONArray templates, Runnable back) {
        content.removeAllViews();
        TextView headline = ui.label(t("选择邮箱服务", "Choose a mail provider"), 16, ui.ink);
        ui.bold(headline);
        ui.pad(headline, 4, 6, 4, 10);
        content.addView(headline);
        for (int i = 0; i < templates.length(); i++) {
            JSONObject template = item(templates, i);
            String provider = str(template, "id");
            LinearLayout tile = ui.row();
            ui.pad(tile, 10, 7, 10, 7);
            tile.setBackground(ui.clickable(ui.surface, 8));
            ImageView avatar = ui.providerIcon(provider, 26);
            tile.addView(avatar, new LinearLayout.LayoutParams(ui.dp(26), ui.dp(26)));
            ui.hgap(tile, 8);
            TextView name = ui.label(str(template, "name"), 13, ui.ink);
            ui.bold(name);
            tile.addView(name, new LinearLayout.LayoutParams(0, -2, 1));
            tile.addView(ui.glyph(R.drawable.lucide_chevron_right, 13, ui.muted),
                new LinearLayout.LayoutParams(ui.dp(13), ui.dp(13)));
            tile.setOnClickListener(v -> form(ui, content, template, null, back, templates));
            content.addView(tile);
            ui.gap(content, 8);
        }
    }

    private static void form(MainActivity ui, LinearLayout content, JSONObject template, JSONObject prior,
                             Runnable back, JSONArray templates) {
        content.removeAllViews();
        String kind = str(template, "id");
        boolean outlook = "Outlook".equals(kind), custom = "CustomImap".equals(kind), gmail = "Gmail".equals(kind);
        LinearLayout panel = card(ui, content, str(template, "name"));
        TextView help = ui.label(gmail ? t("开启 Google 两步验证，再生成 16 位应用专用密码。", "Enable Google 2-Step Verification and create a 16-character App Password.") :
            str(template, "help"), 14, ui.muted);
        help.setLineSpacing(ui.dp(4), 1);
        panel.addView(help);
        JSONArray links = array(template, "links");
        for (int i = 0; i < links.length(); i++) {
            JSONObject link = item(links, i);
            panel.addView(ui.option(str(link, "title"), false, () -> ui.openBrowser(str(link, "url"))));
        }
        JSONObject previous = prior == null ? object() : prior;
        EditText email = ui.input(str(template, "hint"), str(previous, "email"));
        email.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_EMAIL_ADDRESS);
        EditText host = ui.input("imap.example.com", str(obj(previous, "server"), "imap_host"));
        host.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI);
        EditText port = ui.input("993", obj(previous, "server").optString("imap_port", "993"));
        port.setInputType(InputType.TYPE_CLASS_NUMBER);
        EditText password = ui.input("", "");
        password.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD);
        if (!outlook) {
            field(ui, panel, t("邮箱账号", "Email"), email);
            if (custom) {
                field(ui, panel, t("IMAP 服务器（TLS）", "IMAP server (TLS)"), host);
                field(ui, panel, t("端口", "Port"), port);
            }
            field(ui, panel, t("授权码 / 应用专用密码", "Authorization code / app password"), password);
            String suffix = str(template, "suffix");
            if (!suffix.isEmpty()) {
                ui.gap(panel, 7);
                panel.addView(ui.label(t("默认后缀 ", "Default suffix ") + suffix, 12, ui.soft));
            }
        }
        ui.gap(panel, 14);
        TextView status = ui.label("", 13, ui.accent);
        panel.addView(status);
        final TextView[] actions = new TextView[2];
        Toggle submit = save -> {
            ui.hideKeyboard();
            for (TextView view : actions) if (view != null) view.setEnabled(false);
            status.setTextColor(ui.accent);
            status.setText(outlook ? t("请在系统浏览器完成微软授权…", "Complete Microsoft sign-in in your browser…")
                : t("正在验证邮箱连接…", "Verifying the mailbox connection…"));
            JSONObject payload = object("provider", kind, "email", email.getText().toString(), "host", host.getText().toString(),
                "port", port.getText().toString(), "secret", password.getText().toString());
            rpc(WORK, save ? "connect" : "test_account", payload, (value, error) -> {
                if (ui.isDestroyed() || !panel.isAttachedToWindow()) return;
                for (TextView view : actions) if (view != null) view.setEnabled(true);
                if (error != null) {
                    status.setTextColor(ui.danger);
                    status.setText(error);
                } else if (save) {
                    password.setText("");
                    ui.feedback(t("邮箱已连接", "Mailbox connected"));
                    rpc(COMMANDS, "state", object(), (data, failure) -> {
                        if (failure == null) state = (JSONObject) data;
                        ui.updateAccounts();
                        manageBackground(ui);
                        back.run();
                        if (settings().optBoolean("notifications_enabled")) ui.askNotificationPermission();
                    });
                } else {
                    int count = ((JSONObject) value).optInt("count");
                    status.setText(t("连接成功 · 收件箱 " + count + " 封", "Connected · " + count + " in inbox"));
                }
            });
        };
        ui.gap(panel, 9);
        actions[0] = ui.action(outlook ? t("使用 Microsoft 账户登录", "Sign in with Microsoft") : t("保存并收信", "Save and sync"),
            ui.onAccent, ui.accent, () -> submit.accept(true));
        panel.addView(actions[0]);
        if (!outlook) {
            ui.gap(panel, 7);
            actions[1] = ui.action(t("测试连接", "Test connection"), ui.accent, ui.accentWash, () -> submit.accept(false));
            panel.addView(actions[1]);
        }
        ui.gap(panel, 7);
        panel.addView(ui.action(t("选择其他邮箱服务", "Choose another provider"), ui.muted, 0,
            () -> providers(ui, content, templates, back)));
    }

    private static void field(MainActivity ui, LinearLayout parent, String title, EditText field) {
        ui.gap(parent, 11);
        TextView label = ui.label(title, 13, ui.ink);
        ui.bold(label);
        parent.addView(label);
        ui.gap(parent, 5);
        parent.addView(field, new LinearLayout.LayoutParams(-1, -2));
    }

    private static LinearLayout card(MainActivity ui, LinearLayout parent, String title) {
        LinearLayout card = ui.column();
        ui.pad(card, 12, 10, 12, 8);
        card.setBackground(ui.round(ui.surface, 9));
        TextView heading = ui.label(title, 14, ui.ink);
        ui.bold(heading);
        card.addView(heading);
        ui.gap(card, 7);
        LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(-1, -2);
        params.bottomMargin = ui.dp(8);
        parent.addView(card, params);
        return card;
    }

    private static LinearLayout preferenceRow(MainActivity ui, LinearLayout parent, String name) {
        LinearLayout row = ui.row();
        ui.pad(row, 2, 3, 2, 3);
        row.setMinimumHeight(ui.dp(36));
        row.setBackground(ui.clickable(0, 6));
        TextView label = ui.label(name, 13, ui.ink);
        row.addView(label, new LinearLayout.LayoutParams(0, -2, 1));
        parent.addView(row);
        return row;
    }

    private static void row(MainActivity ui, LinearLayout parent, String name, String value, Runnable click) {
        LinearLayout row = preferenceRow(ui, parent, name);
        if (!value.isEmpty() && !"＋".equals(value) && !"⋯".equals(value)) {
            row.addView(ui.label(value, 12, ui.muted));
            ui.hgap(row, 5);
        }
        int icon = "＋".equals(value) ? R.drawable.lucide_plus :
            ("⋯".equals(value) ? R.drawable.lucide_ellipsis : R.drawable.lucide_chevron_right);
        row.addView(ui.glyph(icon, 13, ui.muted), new LinearLayout.LayoutParams(ui.dp(13), ui.dp(13)));
        row.setOnClickListener(v -> click.run());
    }

    private static void choiceRow(MainActivity ui, LinearLayout parent, String name, String[] values, int index,
                                  MainActivity.Selection selected) {
        LinearLayout row = preferenceRow(ui, parent, name);
        LinearLayout button = ui.row();
        ui.pad(button, 7, 0, 7, 0);
        button.setMinimumHeight(ui.dp(28));
        button.setBackground(ui.clickable(ui.field, 6));
        button.addView(ui.label(values[index], 12, ui.ink));
        ui.hgap(button, 6);
        button.addView(ui.glyph(R.drawable.lucide_chevron_down, 12, ui.muted),
            new LinearLayout.LayoutParams(ui.dp(12), ui.dp(12)));
        Runnable choose = () -> ui.choices(name, values, index, button, selected);
        button.setContentDescription(name + " · " + values[index]);
        button.setOnClickListener(v -> choose.run());
        row.setOnClickListener(v -> choose.run());
        row.addView(button);
    }

    private static void toggle(MainActivity ui, LinearLayout parent, String title, boolean checked, Toggle click) {
        LinearLayout row = preferenceRow(ui, parent, title);
        FlatControls.Switch control = new FlatControls.Switch(ui, title, checked);
        Runnable change = () -> {
            boolean value = !control.isChecked();
            control.setChecked(value);
            click.accept(value);
        };
        control.setOnClickListener(v -> change.run());
        row.addView(control, new LinearLayout.LayoutParams(ui.dp(46), ui.dp(30)));
        row.setOnClickListener(v -> change.run());
    }

    private static void patch(MainActivity ui, String key, Object value, boolean rerender) { save(ui, object(key, value), rerender); }

    private static void save(MainActivity ui, JSONObject patch, boolean rerender) {
        operation(ui, "settings", object("patch", patch), rerender);
    }

    private static void operation(MainActivity ui, String op, JSONObject args, boolean rerender) {
        rpc(COMMANDS, op, args, (value, error) -> {
            if (error != null) { ui.feedback(error); ui.refresh(true); return; }
            rpc(COMMANDS, "state", object(), (result, problem) -> {
                if (problem != null || ui.isDestroyed()) return;
                state = (JSONObject) result;
                ui.updateAccounts();
                manageBackground(ui);
                if ("reset".equals(op) || "clear_cache".equals(op)) ui.imageChoices.clear();
                if (rerender || "inbox".equals(ui.page)) ui.refresh(rerender);
            });
        });
    }

    static void activityResult(MainActivity ui, int request, int result, Intent data) {
        if (request != EXPORT_DIAGNOSTICS || result != MainActivity.RESULT_OK || data == null || data.getData() == null) return;
        rpc(COMMANDS, "diag", object(), (value, error) -> {
            if (error != null) { ui.feedback(error); return; }
            WORK.execute(() -> {
                String message;
                try (java.io.OutputStream out = ui.getContentResolver().openOutputStream(data.getData())) {
                    if (out == null) throw new java.io.IOException("File is unavailable");
                    out.write(value.toString().getBytes(java.nio.charset.StandardCharsets.UTF_8));
                    message = t("诊断已导出", "Diagnostics exported");
                } catch (Exception e) { message = e.getMessage(); }
                final String feedback = message;
                MAIN.post(() -> ui.feedback(feedback));
            });
        });
    }

    private static final class Heatmap extends View {
        private final MainActivity ui;
        private final JSONArray days;
        private final TextView detail;
        private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final RectF cell = new RectF();
        private float step;
        private float originY;
        private int columns;

        Heatmap(MainActivity ui, JSONArray days, TextView detail) {
            super(ui);
            this.ui = ui;
            this.days = days;
            this.detail = detail;
            setContentDescription(t("收件热力图，点击查看某天的收件数", "Mail activity heatmap. Tap a day to see its count."));
        }

        @Override protected void onDraw(Canvas canvas) {
            columns = Math.min(34, Math.max(12, getWidth() / ui.dp(9)));
            step = Math.min((float) getWidth() / columns, (float) (getHeight() - ui.dp(10)) / 7);
            originY = (getHeight() - step * 7) / 2;
            int first = days.length() - columns * 7;
            for (int i = 0; i < columns * 7; i++) {
                int count = item(days, first + i).optInt("count");
                paint.setColor(count == 0 ? ui.raised : count >= 6 ? ui.accent :
                    (ui.accent & 0xffffff) | (Math.min(245, 65 + count * 27) << 24));
                float x = (i / 7) * step, y = originY + (i % 7) * step;
                cell.set(x, y, x + step - ui.dp(2), y + step - ui.dp(2));
                canvas.drawRoundRect(cell, ui.dp(2), ui.dp(2), paint);
            }
        }

        @Override public boolean onTouchEvent(MotionEvent event) {
            if (event.getActionMasked() == MotionEvent.ACTION_UP && step > 0) {
                int column = (int) (event.getX() / step), row = (int) ((event.getY() - originY) / step);
                if (row >= 0 && row < 7 && column >= 0 && column < columns) {
                    JSONObject day = item(days, days.length() - columns * 7 + column * 7 + row);
                    detail.setText(str(day, "date") + "   ·   " + t(day.optInt("count") + " 封", day.optInt("count") + " received"));
                }
                performClick();
                return true;
            }
            return event.getActionMasked() == MotionEvent.ACTION_DOWN;
        }

        @Override public boolean performClick() { super.performClick(); return true; }
    }
}
