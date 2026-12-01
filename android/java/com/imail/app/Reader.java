package com.imail.app;

import android.graphics.*;
import android.graphics.drawable.GradientDrawable;
import android.text.*;
import android.text.style.*;
import android.view.*;
import android.widget.*;
import org.json.*;
import static com.imail.app.Engine.*;

final class Reader {
    final MainActivity ui;
    final String id;
    final int generation;
    final boolean loadImages;
    private LinearLayout body;

    private Reader(MainActivity ui, String id) {
        this.ui = ui;
        this.id = id;
        generation = ++ui.readerGeneration;
        Boolean choice = ui.imageChoices.get(id);
        loadImages = choice != null ? choice : true;
    }

    static void show(MainActivity ui, String id, boolean markRead) {
        ui.page = "reader";
        ui.base();
        Reader reader = new Reader(ui, id);
        ui.toolbar(t("邮件", "Message"), ui::onBackPressed, null);
        rpc(READER, "detail", object("id", id), (value, error) -> {
            if (!reader.active()) return;
            if (error != null) {
                TextView problem = ui.label(t("无法打开邮件", "Unable to open message") + "\n" + error, 15, ui.muted);
                ui.pad(problem, 24, 25, 24, 12);
                ui.root.addView(problem);
            } else reader.render((JSONObject) value);
        });
        if (markRead) rpc(COMMANDS, "read", object("id", id, "enabled", true), (value, error) -> {
            if (error == null) ui.refresh(false);
        });
    }

    private boolean active() {
        return !ui.isDestroyed() && generation == ui.readerGeneration &&
            id.equals(ui.message) && "reader".equals(ui.page);
    }

    private void render(JSONObject detail) {
        JSONObject message = obj(detail, "summary");
        String plain = str(detail, "plain");
        JSONArray safe = detail.optJSONArray("blocks");
        ui.root.removeAllViews();
        FrameLayout more = ui.icon(R.drawable.lucide_ellipsis, t("更多邮件操作", "More message actions"), () -> {
            LinearLayout actions = ui.column();
            ui.pad(actions, 8, 8, 8, 8);
            FlatControls.Overlay sheet = ui.sheet(actions);
            if (!ui.plainMode && detail.optInt("remote") > 0) {
                actions.addView(ui.option(loadImages ? t("关闭图片", "Hide images") : t("加载图片", "Load images"),
                    false, () -> { sheet.dismiss(); ui.imageChoices.put(id, !loadImages); show(ui, id, false); }));
            }
            actions.addView(ui.option(t("复制主题", "Copy subject"), false, () -> { sheet.dismiss(); ui.copy(ui.subject(message)); }));
            actions.addView(ui.option(t("复制发件人", "Copy sender"), false, () -> {
                sheet.dismiss(); ui.copy(str(message, "from_addr"));
            }));
            actions.addView(ui.option(message.optBoolean("is_read") ? t("标为未读", "Mark unread") : t("标为已读", "Mark read"),
                false, () -> { sheet.dismiss(); ui.mailChange("read", id, !message.optBoolean("is_read"), true); }));
            actions.addView(ui.option(message.optBoolean("is_archived") ? t("取消归档", "Unarchive") : t("归档邮件", "Archive"),
                false, () -> { sheet.dismiss(); ui.mailChange("archive", id, !message.optBoolean("is_archived"), true); }));
            sheet.show();
        });
        LinearLayout buttons = ui.row();
        if (safe != null && safe.length() > 0) {
            FrameLayout modeBtn = ui.icon(R.drawable.lucide_file_text,
                ui.plainMode ? t("显示富文本", "Rich text") : t("查看纯文本", "Plain text"),
                () -> { ui.plainMode = !ui.plainMode; show(ui, id, false); });
            if (ui.plainMode) ui.tintIcon(modeBtn, ui.blue);
            buttons.addView(modeBtn);
        }
        buttons.addView(ui.icon(R.drawable.lucide_copy, t("复制正文", "Copy message body"), () -> ui.copy(plain)));
        boolean starred = message.optBoolean("is_starred");
        FrameLayout star = ui.icon(R.drawable.lucide_star, starred ? t("取消星标", "Remove star") : t("添加星标", "Star"),
            () -> ui.mailChange("star", id, !starred, true));
        if (starred) ui.tintIcon(star, ui.gold);
        buttons.addView(star);
        buttons.addView(more);
        ui.toolbar(t("邮件", "Message"), ui::onBackPressed, buttons);

        LinearLayout content = ui.scroll(ui.root);
        ui.pad(content, 10, 4, 10, 16);
        TextView title = selectable(ui.subject(message), 19, ui.ink);
        ui.bold(title);
        ui.pad(title, 8, 5, 8, 8);
        content.addView(title);
        LinearLayout envelope = ui.column();
        ui.pad(envelope, 10, 9, 10, 9);
        envelope.setBackground(ui.round(ui.surface, 9));
        String name = str(message, "from_name"), from = str(message, "from_addr");
        TextView sender = selectable(name.isEmpty() || name.equals(from) ? from : name + "  ·  " + from, 14, ui.ink);
        ui.bold(sender);
        LinearLayout senderRow = ui.row();
        senderRow.addView(ui.providerIcon(str(message, "account_provider"), 15), new LinearLayout.LayoutParams(ui.dp(15), ui.dp(15)));
        ui.hgap(senderRow, 6);
        senderRow.addView(sender, new LinearLayout.LayoutParams(0, -2, 1));
        envelope.addView(senderRow);
        String to = str(message, "to_addr");
        if (!to.isEmpty()) {
            ui.gap(envelope, 5);
            envelope.addView(selectable(t("收件人  ", "To  ") + to, 13, ui.muted));
        }
        ui.gap(envelope, 5);
        envelope.addView(selectable(MainActivity.date(message.optLong("date_ts"), true), 12, ui.soft));
        content.addView(envelope);
        ui.gap(content, 9);
        body = ui.column();
        ui.pad(body, 10, 11, 10, 12);
        body.setBackground(ui.round(ui.surface, 18));
        content.addView(body, new LinearLayout.LayoutParams(-1, -2));
        if (ui.plainMode || safe == null || safe.length() == 0) {
            renderPlain(plain);
        } else {
            renderBlocks(body, safe, 0);
            if (detail.optBoolean("truncated")) {
                ui.gap(body, 8);
                body.addView(ui.label(t("内容较长，可切换纯文本查看", "Long message. Switch to plain text to read more."), 13, ui.muted));
            }
        }

        JSONArray files = array(detail, "attachments");
        if (files.length() > 0) {
            ui.gap(content, 14);
            TextView attachments = ui.label(t("附件", "Attachments") + " (" + files.length() + ")", 15, ui.ink);
            ui.bold(attachments);
            content.addView(attachments);
            for (int i = 0; i < files.length(); i++) {
                JSONObject file = item(files, i);
                ui.gap(content, 6);
                String attId = str(file, "id");
                String filename = str(file, "filename");
                String mime = str(file, "mime_type");
                String size = android.text.format.Formatter.formatShortFileSize(ui, file.optLong("size_bytes"));
                LinearLayout tile = ui.row();
                tile.setBackground(ui.round(ui.surface, 12));
                ui.pad(tile, 12, 10, 12, 10);
                ImageView clip = new ImageView(ui);
                clip.setImageResource(R.drawable.lucide_paperclip);
                clip.setColorFilter(ui.muted, PorterDuff.Mode.SRC_IN);
                tile.addView(clip, new LinearLayout.LayoutParams(ui.dp(16), ui.dp(16)));
                ui.hgap(tile, 8);
                LinearLayout info = ui.column();
                TextView nameView = ui.label(filename, 14, ui.ink);
                ui.bold(nameView);
                info.addView(nameView);
                info.addView(ui.label(size, 12, ui.muted));
                tile.addView(info, new LinearLayout.LayoutParams(0, -2, 1));
                TextView hint = ui.label(t("查看 / 下载", "Open / Save"), 12, ui.accent);
                tile.addView(hint);
                tile.setOnClickListener(v -> attachmentActions(attId, filename, mime));
                content.addView(tile);
            }
        }
    }

    private void attachmentActions(String attId, String filename, String mime) {
        LinearLayout actions = ui.column();
        ui.pad(actions, 10, 10, 10, 10);
        TextView head = ui.label(filename, 14, ui.ink);
        ui.bold(head);
        ui.pad(head, 8, 4, 8, 8);
        actions.addView(head);
        FlatControls.Overlay sheet = ui.sheet(actions);
        actions.addView(ui.option(t("查看 / 打开附件", "Open attachment"), true, () -> {
            sheet.dismiss();
            fetchAttachment(attId, filename, mime, false);
        }));
        actions.addView(ui.option(t("保存到下载目录", "Save to Downloads"), false, () -> {
            sheet.dismiss();
            fetchAttachment(attId, filename, mime, true);
        }));
        actions.addView(ui.option(t("取消", "Cancel"), false, sheet::dismiss));
        sheet.show();
    }

    private void fetchAttachment(String attId, String filename, String mime, boolean saveToDownloads) {
        ui.feedback(t("正在准备附件…", "Preparing attachment…"));
        rpc(WORK, "attachment", object("id", attId), (value, error) -> {
            if (ui.isDestroyed()) return;
            if (error != null) {
                ui.feedback(t("获取附件失败：", "Failed to get attachment: ") + error);
                return;
            }
            JSONObject info = (JSONObject) value;
            String path = str(info, "path");
            String name = str(info, "filename");
            if (name.isEmpty()) name = filename;
            String type = str(info, "mime");
            if (type.isEmpty()) type = mime.isEmpty() ? "application/octet-stream" : mime;
            java.io.File src = new java.io.File(path);
            if (!src.isFile()) {
                ui.feedback(t("附件文件不可用", "Attachment file unavailable"));
                return;
            }
            if (saveToDownloads) {
                final String finalName = name;
                final String finalType = type;
                WORK.execute(() -> {
                    String err = saveAttachmentToDownloads(src, finalName, finalType);
                    MAIN.post(() -> {
                        if (err == null) {
                            ui.feedback(t("已保存到下载/iMail/" + finalName, "Saved to Downloads/iMail/" + finalName));
                            openDownloadsDirectory();
                        } else {
                            ui.feedback(t("保存失败：", "Save failed: ") + err);
                        }
                    });
                });
            } else {
                android.net.Uri uri = AttachmentProvider.uriFor(attId, src.getName());
                android.content.Intent intent = new android.content.Intent(android.content.Intent.ACTION_VIEW)
                    .setDataAndType(uri, type)
                    .addFlags(android.content.Intent.FLAG_GRANT_READ_URI_PERMISSION);
                try {
                    ui.startActivity(android.content.Intent.createChooser(intent, name));
                } catch (android.content.ActivityNotFoundException e) {
                    ui.feedback(t("手机上没有可打开该文件的应用", "No app found to open this file"));
                }
            }
        });
    }

    private String saveAttachmentToDownloads(java.io.File src, String filename, String mime) {
        try {
            if (android.os.Build.VERSION.SDK_INT >= 29) {
                android.content.ContentValues values = new android.content.ContentValues();
                values.put(android.provider.MediaStore.Downloads.DISPLAY_NAME, filename);
                values.put(android.provider.MediaStore.Downloads.MIME_TYPE, mime);
                values.put(android.provider.MediaStore.Downloads.RELATIVE_PATH,
                    android.os.Environment.DIRECTORY_DOWNLOADS + "/iMail");
                android.net.Uri uri = ui.getContentResolver().insert(
                    android.provider.MediaStore.Downloads.EXTERNAL_CONTENT_URI, values);
                if (uri == null) return "MediaStore insert failed";
                try (java.io.InputStream in = new java.io.FileInputStream(src);
                     java.io.OutputStream out = ui.getContentResolver().openOutputStream(uri)) {
                    if (out == null) return "Cannot open output stream";
                    byte[] buf = new byte[16384];
                    int n;
                    while ((n = in.read(buf)) != -1) out.write(buf, 0, n);
                }
                return null;
            }
            java.io.File dir = new java.io.File(
                android.os.Environment.getExternalStoragePublicDirectory(android.os.Environment.DIRECTORY_DOWNLOADS),
                "iMail");
            if (!dir.exists() && !dir.mkdirs()) return "Cannot create Downloads/iMail";
            java.io.File dst = new java.io.File(dir, filename);
            try (java.io.InputStream in = new java.io.FileInputStream(src);
                 java.io.OutputStream out = new java.io.FileOutputStream(dst)) {
                byte[] buf = new byte[16384];
                int n;
                while ((n = in.read(buf)) != -1) out.write(buf, 0, n);
            }
            return null;
        } catch (Exception e) {
            return e.getMessage();
        }
    }

    private void openDownloadsDirectory() {
        try {
            android.content.Intent intent = new android.content.Intent(android.app.DownloadManager.ACTION_VIEW_DOWNLOADS)
                .addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK);
            ui.startActivity(intent);
            return;
        } catch (Exception ignored) { }
        try {
            android.net.Uri uri = android.provider.DocumentsContract.buildRootUri(
                "com.android.providers.downloads.documents", "downloads");
            android.content.Intent fallback = new android.content.Intent(android.content.Intent.ACTION_VIEW)
                .setDataAndType(uri, android.provider.DocumentsContract.Document.MIME_TYPE_DIR)
                .addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK);
            ui.startActivity(fallback);
        } catch (Exception ignored) { }
    }

    private TextView selectable(CharSequence text, float size, int color) {
        TextView view = ui.label(text, size, color);
        view.setTextIsSelectable(true);
        view.setLineSpacing(ui.dp(3), 1f);
        ui.styleTextEditing(view);
        ui.installEditingMenu(view);
        return view;
    }

    private void renderPlain(String plain) {
        if (plain.trim().isEmpty()) {
            body.addView(selectable(t("没有邮件正文", "No message body"), 15, ui.muted));
            return;
        }
        SpannableString content = new SpannableString(plain);
        java.util.regex.Matcher links = android.util.Patterns.WEB_URL.matcher(plain);
        while (links.find()) {
            String url = links.group();
            if (url.startsWith("http://") || url.startsWith("https://")) {
                content.setSpan(linkSpan(url), links.start(), links.end(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
            }
        }
        body.addView(linkText(content, 16, ui.ink));
    }

    private TextView linkText(CharSequence text, float size, int color) {
        TextView view = selectable(text, size, color);
        view.setText(text, TextView.BufferType.SPANNABLE);
        view.setOnTouchListener((v, event) -> {
            if (event.getActionMasked() != MotionEvent.ACTION_UP ||
                event.getEventTime() - event.getDownTime() > ViewConfiguration.getLongPressTimeout() ||
                view.getLayout() == null || view.hasSelection()) return false;
            int offset = view.getOffsetForPosition(event.getX(), event.getY());
            if (offset < 0 || offset >= view.length()) return false;
            ClickableSpan[] links = ((Spanned) view.getText()).getSpans(offset, offset, ClickableSpan.class);
            if (links.length == 0) return false;
            links[0].onClick(view);
            return true;
        });
        view.setMovementMethod(android.text.method.LinkMovementMethod.getInstance());
        return view;
    }

    private ClickableSpan linkSpan(String url) {
        return new ClickableSpan() {
            @Override public void onClick(View widget) { inspect(url); }
            @Override public void updateDrawState(TextPaint paint) {
                paint.setColor(ui.accent);
                paint.setUnderlineText(true);
            }
        };
    }

    private void renderBlocks(LinearLayout target, JSONArray blocks, int depth) {
        if (depth > 18) return;
        for (int i = 0; i < blocks.length(); i++) {
            JSONObject block = item(blocks, i);
            String kind = str(block, "kind");
            switch (kind) {
                case "layout": renderLayout(target, block, depth); break;
                case "line":
                    View line = new View(ui);
                    line.setBackgroundColor(ui.raised);
                    target.addView(line, new LinearLayout.LayoutParams(-1, ui.dp(1)));
                    break;
                case "image": remoteImage(target, block); break;
                case "button":
                    TextView button = ui.action(str(block, "text"), ui.accent, ui.accentWash,
                        () -> inspect(str(block, "href")));
                    LinearLayout.LayoutParams buttonParams = new LinearLayout.LayoutParams(-2, -2);
                    buttonParams.gravity = alignment(str(block, "align"));
                    target.addView(button, buttonParams);
                    break;
                case "code":
                    TextView code = selectable(str(block, "text"), 13, ui.ink);
                    code.setTypeface(Typeface.MONOSPACE);
                    code.setBackground(ui.round(ui.raised, 10));
                    ui.pad(code, 10, 8, 10, 8);
                    target.addView(code);
                    break;
                default: renderText(target, block, kind); break;
            }
            if (i + 1 < blocks.length() && target.getOrientation() == LinearLayout.VERTICAL && !"layout".equals(kind)) ui.gap(target, 8);
        }
    }

    private void renderText(LinearLayout target, JSONObject block, String kind) {
        SpannableStringBuilder text = new SpannableStringBuilder();
        if ("bullet".equals(kind)) text.append("•  ");
        JSONArray parts = array(block, "spans");
        for (int i = 0; i < parts.length(); i++) {
            JSONObject span = item(parts, i);
            String part = str(span, "text");
            if (part.isEmpty()) continue;
            int start = text.length();
            text.append(part);
            int end = text.length(), flags = Spanned.SPAN_EXCLUSIVE_EXCLUSIVE;
            int style = (span.optBoolean("bold") ? Typeface.BOLD : 0) | (span.optBoolean("italic") ? Typeface.ITALIC : 0);
            if (style != 0) text.setSpan(new StyleSpan(style), start, end, flags);
            if (span.optBoolean("underline")) text.setSpan(new UnderlineSpan(), start, end, flags);
            if (span.optBoolean("strike")) text.setSpan(new StrikethroughSpan(), start, end, flags);
            if (span.optBoolean("code")) text.setSpan(new TypefaceSpan("monospace"), start, end, flags);
            if (!span.isNull("color")) {
                int rgb = Color.BLACK | span.optInt("color");
                float brightness = (Color.red(rgb) * 0.299f + Color.green(rgb) * 0.587f + Color.blue(rgb) * 0.114f) / 255f;
                if ((ui.dark && brightness > .48f) || (!ui.dark && brightness < .59f)) {
                    text.setSpan(new ForegroundColorSpan(rgb), start, end, flags);
                }
            }
            String url = str(span, "href");
            if (!url.isEmpty()) text.setSpan(linkSpan(url), start, end, flags);
        }
        float size = (float) Math.max(12, Math.min(29, block.optDouble("size", "heading".equals(kind)
            ? Math.max(18, 26 - block.optInt("level") * 2) : 16)));
        TextView view = linkText(text, size, ui.ink);
        view.setGravity(alignment(str(block, "align")));
        if ("heading".equals(kind)) ui.bold(view);
        if ("quote".equals(kind)) {
            view.setBackground(ui.round(ui.raised, 10));
            ui.pad(view, 11, 8, 11, 8);
        }
        target.addView(view, new LinearLayout.LayoutParams(-1, -2));
    }

    private void renderLayout(LinearLayout target, JSONObject block, int depth) {
        JSONObject style = obj(block, "style");
        LinearLayout group = ui.column();
        String kind = str(style, "kind");
        if ("Row".equals(kind)) group.setOrientation(LinearLayout.HORIZONTAL);
        group.setGravity(alignment(str(style, "align")) | Gravity.TOP);
        JSONArray padding = array(style, "padding");
        ui.pad(group, capped(padding, 3), capped(padding, 0), capped(padding, 1), capped(padding, 2));
        int width = -1;
        int screenWidth = Math.max(ui.dp(100), ui.root.getWidth() - ui.dp(62));
        if (target.getOrientation() != LinearLayout.HORIZONTAL) {
            JSONObject w = obj(style, "width"), max = obj(style, "max");
            int limit = length(max, screenWidth, screenWidth);
            if (depth <= 1 && (w.length() != 0 || max.length() != 0)) width = Math.min(limit, length(w, screenWidth, screenWidth));
        }
        LinearLayout.LayoutParams lp = target.getOrientation() == LinearLayout.HORIZONTAL
            ? new LinearLayout.LayoutParams(0, -2, weight(style)) : new LinearLayout.LayoutParams(width, -2);
        lp.gravity = alignment(str(style, "align"));
        if (!style.isNull("border")) {
            GradientDrawable outline = ui.round(Color.TRANSPARENT, (float) style.optDouble("radius", 0));
            outline.setStroke(ui.dp(1), ui.raised);
            group.setBackground(outline);
        }
        target.addView(group, lp);
        renderBlocks(group, array(block, "blocks"), depth + 1);
    }

    private int capped(JSONArray padding, int i) { return (int) Math.min(18, Math.max(0, padding.optDouble(i, 0))); }
    private float weight(JSONObject style) {
        JSONObject width = obj(style, "width");
        if (width.has("fraction")) return (float) Math.max(.05, width.optDouble("fraction", .3));
        if (width.has("px")) return (float) Math.max(.05, Math.min(1, width.optDouble("px", 90) / 330));
        return .34f;
    }
    private int alignment(String value) {
        return "center".equals(value) ? Gravity.CENTER_HORIZONTAL : ("right".equals(value) ? Gravity.END : Gravity.START);
    }
    private int length(JSONObject data, int available, int fallback) {
        if (data.has("px")) return Math.max(1, Math.min(available, ui.dp((float) data.optDouble("px", 0))));
        if (data.has("fraction")) return Math.max(1, Math.min(available, (int) (available * data.optDouble("fraction", 1))));
        return fallback;
    }

    private void remoteImage(LinearLayout target, JSONObject block) {
        String url = str(block, "url"), href = str(block, "href");
        String alt = str(block, "alt"), domain = str(block, "domain");
        TextView placeholder = ui.action(alt.isEmpty() ? t("远程图片", "Remote image") + "  ·  " + domain : alt,
            ui.muted, ui.raised, () -> {
                if (!loadImages) {
                    ui.confirm(t("加载远程图片", "Load remote images"),
                        t("图片由邮件中的网站提供。加载后对方可能知道你打开了邮件。", "The sender may learn that you opened the message."),
                        t("加载", "Load"), () -> { ui.imageChoices.put(id, true); show(ui, id, false); });
                } else if (!href.isEmpty()) inspect(href);
                else ui.copy(url);
            });
        target.addView(placeholder);
        if (!loadImages) return;
        MAIN.post(() -> {
            if (!active() || placeholder.getParent() != target) return;
            rpc(WORK, "image", object("url", url), (value, error) -> {
                if (!active() || error != null || placeholder.getParent() != target) return;
                int available = target.getWidth() - target.getPaddingLeft() - target.getPaddingRight();
                if (available < ui.dp(10)) available = ui.root.getWidth() - ui.dp(62);
                int width = length(obj(block, "width"), available, available);
                int max = length(obj(block, "max"), available, available);
                final int limit = Math.min(width, max);
                WORK.execute(() -> {
                    String path = value.toString();
                    BitmapFactory.Options options = new BitmapFactory.Options();
                    options.inJustDecodeBounds = true;
                    BitmapFactory.decodeFile(path, options);
                    if (options.outWidth < 1 || options.outHeight < 1) return;
                    options.inSampleSize = 1;
                    while (options.outWidth / options.inSampleSize > Math.max(limit * 2, 800)
                        || options.outHeight / options.inSampleSize > 2400) options.inSampleSize *= 2;
                    options.inJustDecodeBounds = false;
                    Bitmap bitmap = BitmapFactory.decodeFile(path, options);
                    if (bitmap == null) return;
                    MAIN.post(() -> {
                        if (!active() || placeholder.getParent() != target) return;
                        ImageView image = new ImageView(ui);
                        image.setScaleType(ImageView.ScaleType.FIT_CENTER);
                        image.setAdjustViewBounds(true);
                        image.setImageBitmap(bitmap);
                        image.setContentDescription(alt);
                        if (!href.isEmpty()) image.setOnClickListener(v -> inspect(href));
                        float radius = (float) block.optDouble("radius", 5);
                        if (radius > 0) {
                            image.setBackground(ui.round(ui.surface, Math.min(radius, 20)));
                            image.setClipToOutline(true);
                        }
                        int i = target.indexOfChild(placeholder);
                        target.removeViewAt(i);
                        LinearLayout.LayoutParams p = new LinearLayout.LayoutParams(limit, -2);
                        p.gravity = alignment(str(block, "align"));
                        target.addView(image, i, p);
                    });
                });
            });
        });
    }

    private void inspect(String url) {
        if (!url.startsWith("https://") && !url.startsWith("http://")) return;
        LinearLayout content = ui.column();
        ui.pad(content, 14, 14, 14, 12);
        LinearLayout titleRow = ui.row();
        ImageView badge = new ImageView(ui);
        badge.setImageResource(R.drawable.lucide_shield_check);
        badge.setColorFilter(ui.muted, PorterDuff.Mode.SRC_IN);
        badge.setVisibility(View.GONE);
        LinearLayout.LayoutParams badgeParams = new LinearLayout.LayoutParams(ui.dp(18), ui.dp(18));
        badgeParams.rightMargin = ui.dp(7);
        titleRow.addView(badge, badgeParams);
        TextView title = ui.label(t("链接安全检查", "Link safety check"), 15, ui.ink);
        ui.bold(title);
        titleRow.addView(title);
        content.addView(titleRow);
        ui.gap(content, 8);
        TextView address = selectable(url, 13, ui.muted);
        content.addView(address);
        ui.gap(content, 10);
        LinearLayout report = ui.column();
        report.addView(ui.label(t("正在检查链接…", "Checking link…"), 14, ui.muted));
        content.addView(report);
        ui.gap(content, 9);
        FlatControls.Overlay sheet = ui.sheet(content);
        content.addView(ui.option(t("复制链接", "Copy link"), false, () -> ui.copy(url)));
        TextView open = ui.option(t("在浏览器打开", "Open in browser"), true, () -> {});
        open.setEnabled(false);
        content.addView(open);
        content.addView(ui.option(t("关闭", "Close"), false, sheet::dismiss));
        sheet.show();
        rpc(WORK, "link", object("url", url), (value, error) -> {
            if (!sheet.isShowing() || !active()) return;
            report.removeAllViews();
            if (error != null) {
                badge.setImageResource(R.drawable.lucide_x);
                badge.setColorFilter(ui.danger, PorterDuff.Mode.SRC_IN);
                badge.setVisibility(View.VISIBLE);
                report.addView(ui.label(error, 14, ui.danger));
                return;
            }
            JSONObject result = (JSONObject) value;
            String level = str(result, "level");
            boolean dangerous = "Dangerous".equals(level);
            boolean caution = "Caution".equals(level);
            badge.setImageResource(dangerous ? R.drawable.lucide_x : R.drawable.lucide_shield_check);
            badge.setColorFilter(dangerous ? ui.danger : (caution ? ui.gold : ui.accent), PorterDuff.Mode.SRC_IN);
            badge.setVisibility(View.VISIBLE);
            TextView summary = ui.label(str(result, zh() ? "zh" : "en"), 15, dangerous ? ui.danger : ui.ink);
            ui.bold(summary);
            report.addView(summary);
            JSONArray items = array(result, "items");
            for (int i = 0; i < items.length(); i++) {
                JSONObject row = item(items, i);
                ui.gap(report, 7);
                report.addView(ui.label(str(row, zh() ? "zh" : "en") + "  ·  " +
                    str(row, zh() ? "detail_zh" : "detail_en"), 13, ui.muted));
            }
            open.setEnabled(!dangerous);
            if (dangerous) open.setText(t("已拦截风险链接", "Unsafe link blocked"));
            open.setOnClickListener(v -> { sheet.dismiss(); ui.openBrowser(url); });
        });
    }
}
