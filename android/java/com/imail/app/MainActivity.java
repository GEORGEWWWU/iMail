package com.imail.app;

import android.Manifest;
import android.app.Activity;
import android.content.*;
import android.content.res.Configuration;
import android.content.res.ColorStateList;
import android.graphics.*;
import android.graphics.drawable.*;
import android.net.Uri;
import android.os.*;
import android.text.*;
import android.view.*;
import android.view.inputmethod.InputMethodManager;
import android.widget.*;
import org.json.*;
import java.text.SimpleDateFormat;
import java.util.*;
import static com.imail.app.Engine.*;

public final class MainActivity extends Activity {
    FrameLayout frame;
    LinearLayout root;
    TextView title, subtitle;
    FrameLayout syncButton;
    FlatControls.Overlay overlay;
    ListView list;
    private PullToRefresh pullToRefresh;
    LinearLayout emptyView;
    TextView empty, emptyAction;
    EditText searchField;
    final ArrayList<JSONObject> mail = new ArrayList<>();
    final Map<String, JSONObject> accounts = new HashMap<>();
    final Map<String, Boolean> imageChoices = new HashMap<>();
    final HashSet<String> pendingSync = new HashSet<>();
    final Handler handler = MAIN;
    MailAdapter adapter;
    String folder = "inbox", filter = "", query = "", account = "", message = "";
    String page = "inbox";
    boolean isVisible, dark, syncFailed, loading, plainMode, initialList, syncActive;
    int bg, listBg, surface, raised, field, hover, selected, scrim, ink, muted, soft, accent, accentPressed, accentWash, onAccent, danger, blue, gold;
    int generation, readerGeneration, total, requestId, savedListPosition, savedListTop;
    View statusToast;
    private String pendingPreview;
    private android.media.MediaPlayer audition;
    FrameLayout topButton;
    boolean searchOpen;
    private final Runnable changed = () -> refresh(false);
    private final Runnable find = () -> loadList(true, false);

    @Override public void onCreate(Bundle saved) {
        super.onCreate(saved);
        Engine.activity = this;
        setVolumeControlStream(android.media.AudioManager.STREAM_MUSIC);
        if (saved != null) {
            folder = saved.getString("folder", "inbox");
            filter = saved.getString("filter", "");
            query = saved.getString("query", "");
            account = saved.getString("account", "");
            searchOpen = saved.getBoolean("searchOpen", !query.isEmpty());
            message = saved.getString("message", "");
        }
        colors();
        if (startupError != null) {
            base();
            TextView problem = label(t("iMail 启动失败", "iMail could not start") + "\n" + startupError, 18, ink);
            pad(problem, 24, 24, 24, 24);
            root.addView(problem);
            return;
        }
        updateAccounts();
        String incoming = getIntent().getStringExtra("message");
        if (incoming != null && !incoming.isEmpty()) message = incoming;
        if (message.isEmpty()) inbox(); else openMessage(message);
    }

    @Override protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        Preferences.activityResult(this, request, result, data);
    }

    @Override public void onSaveInstanceState(Bundle state) {
        super.onSaveInstanceState(state);
        state.putString("folder", folder);
        state.putString("filter", filter);
        state.putString("query", query);
        state.putString("account", account);
        state.putString("message", message);
        state.putBoolean("searchOpen", searchOpen);
    }

    @Override protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        String id = intent.getStringExtra("message");
        if (id != null && !id.isEmpty()) openMessage(id);
    }

    @Override protected void onStart() {
        super.onStart();
        isVisible = true;
        if (startupError == null) {
            rpc(COMMANDS, "resume", object(), (value, error) -> { if (error != null) feedback(error); });
            refresh(false);
            manageBackground(this);
            if (coldStartSyncPending) {
                coldStartSyncPending = false;
                if (hasEnabledAccounts()) syncNow();
            }
        }
    }

    @Override protected void onStop() {
        super.onStop();
        isVisible = false;
        stopAudition();
    }

    @Override protected void onResume() {
        super.onResume();
        if (root != null) {
            TextView status = root.findViewWithTag("background-mail-permission");
            if (status != null) status.setText(backgroundMailStatus());
        }
    }

    private boolean batteryExempt() {
        return getSystemService(PowerManager.class).isIgnoringBatteryOptimizations(getPackageName());
    }

    String backgroundMailStatus() {
        return batteryExempt() ? t("已允许", "Allowed") : t("受省电限制", "Battery restricted");
    }

    void openBackgroundMailSettings() {
        Uri app = Uri.fromParts("package", getPackageName(), null);
        if (!batteryExempt()) {
            try {
                startActivity(new Intent(android.provider.Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, app));
                return;
            } catch (ActivityNotFoundException | SecurityException ignored) { }
        }
        startActivity(new Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS, app));
    }

    @Override protected void onDestroy() {
        handler.removeCallbacks(changed);
        handler.removeCallbacks(find);
        if (Engine.activity == this) Engine.activity = null;
        super.onDestroy();
    }

    @Override public void onConfigurationChanged(Configuration config) {
        super.onConfigurationChanged(config);
        if (startupError != null) return;
        boolean before = dark;
        colors();
        if (before != dark) rerender();
    }

    @Override public void onBackPressed() {
        if (overlay != null) overlay.dismiss();
        else if (!"inbox".equals(page)) inbox();
        else if (searchOpen) closeSearch();
        else super.onBackPressed();
    }

    void rerender() {
        if ("reader".equals(page)) Reader.show(this, message, false);
        else if ("settings".equals(page)) Preferences.show(this);
        else if ("accounts".equals(page)) Preferences.accounts(this);
        else if ("add".equals(page)) Preferences.add(this, null, null);
        else inbox();
    }

    void colors() {
        String theme = str(settings(), "theme");
        int night = getResources().getConfiguration().uiMode & Configuration.UI_MODE_NIGHT_MASK;
        dark = "Dark".equals(theme) || (!"Light".equals(theme) && night == Configuration.UI_MODE_NIGHT_YES);
        bg = dark ? 0xff0e0e10 : 0xfff2f2f3;
        listBg = dark ? 0xff141416 : 0xfff8f8f9;
        surface = dark ? 0xff1b1b1e : 0xffffffff;
        raised = dark ? 0x08ffffff : 0x07000000;
        field = dark ? 0x0cffffff : 0x0a000000;
        hover = dark ? 0x10ffffff : 0x0d000000;
        selected = dark ? 0x18ffffff : 0x14000000;
        scrim = dark ? 0x78000000 : 0x38000000;
        ink = dark ? 0xfff2f2f4 : 0xff141416;
        muted = dark ? 0xff9d9da5 : 0xff5a5a62;
        soft = dark ? 0xff63636b : 0xff909098;
        accent = dark ? 0xff22b573 : 0xff168a5b;
        accentPressed = dark ? 0xff1ca064 : 0xff12734b;
        accentWash = dark ? 0x2022b573 : 0x18168a5b;
        blue = dark ? 0xff60a5fa : 0xff2563eb;
        gold = dark ? 0xfff2b84b : 0xffd99b16;
        onAccent = Color.WHITE;
        danger = dark ? 0xfff87171 : 0xffdc2626;
    }

    int dp(float n) { return Math.round(n * getResources().getDisplayMetrics().density); }

    void base() {
        if (overlay != null) overlay.dismiss();
        pullToRefresh = null;
        frame = new FrameLayout(this);
        frame.setBackgroundColor(bg);
        frame.setId(R.id.app_frame);
        root = column();
        frame.addView(root, new FrameLayout.LayoutParams(-1, -1));
        setContentView(frame);
        getWindow().setStatusBarColor(bg);
        getWindow().setNavigationBarColor(bg);
        if (Build.VERSION.SDK_INT >= 29) getWindow().setNavigationBarContrastEnforced(false);
        int flags = dark ? 0 : View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR;
        if (!dark && Build.VERSION.SDK_INT >= 26) flags |= View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
        getWindow().getDecorView().setSystemUiVisibility(flags);
        if (Build.VERSION.SDK_INT >= 35) {
            frame.setOnApplyWindowInsetsListener((v, insets) -> {
                int type = WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout();
                InsetsCompat.apply(v, insets.getInsets(type), insets.getInsets(WindowInsets.Type.ime()).bottom);
                return insets;
            });
            frame.requestApplyInsets();
        }
        statusToast = null;
    }

    private static final class InsetsCompat {
        static void apply(View v, android.graphics.Insets bars, int ime) {
            v.setPadding(bars.left, bars.top, bars.right, Math.max(bars.bottom, ime));
        }
    }

    LinearLayout row() {
        LinearLayout layout = new LinearLayout(this);
        layout.setOrientation(LinearLayout.HORIZONTAL);
        layout.setGravity(Gravity.CENTER_VERTICAL);
        return layout;
    }

    LinearLayout column() {
        LinearLayout layout = new LinearLayout(this);
        layout.setOrientation(LinearLayout.VERTICAL);
        return layout;
    }

    void pad(View view, int l, int t, int r, int b) { view.setPadding(dp(l), dp(t), dp(r), dp(b)); }

    GradientDrawable round(int color, float radius) {
        GradientDrawable shape = new GradientDrawable();
        shape.setColor(color);
        shape.setCornerRadius(dp(radius));
        return shape;
    }

    Drawable clickable(int color, int radius) {
        return clickable(color, radius, selected);
    }

    Drawable clickable(int color, int radius, int pressed) {
        StateListDrawable background = new StateListDrawable();
        background.addState(new int[]{-android.R.attr.state_enabled}, round(color, radius));
        background.addState(new int[]{android.R.attr.state_pressed}, round(
            color == accent ? accentPressed : (color == Color.TRANSPARENT ? pressed : overlayColor(pressed, color)), radius));
        background.addState(new int[]{android.R.attr.state_focused}, round(
            color == Color.TRANSPARENT ? hover : overlayColor(hover, color), radius));
        background.addState(new int[0], round(color, radius));
        return background;
    }

    private int overlayColor(int top, int bottom) {
        int alpha = Color.alpha(top);
        int inverse = 255 - alpha;
        int newAlpha = alpha + Color.alpha(bottom) * inverse / 255;
        if (newAlpha == 0) return 0;
        int scale = Color.alpha(bottom) * inverse / 255;
        return Color.argb(newAlpha,
            (Color.red(top) * alpha + Color.red(bottom) * scale) / newAlpha,
            (Color.green(top) * alpha + Color.green(bottom) * scale) / newAlpha,
            (Color.blue(top) * alpha + Color.blue(bottom) * scale) / newAlpha);
    }

    TextView label(CharSequence text, float size, int color) {
        TextView view = new TextView(this);
        view.setText(text);
        view.setTextSize(size);
        view.setTextColor(color);
        view.setIncludeFontPadding(false);
        return view;
    }

    void bold(TextView text) { text.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL)); }

    TextView action(String text, int tint, int background, Runnable click) {
        TextView view = label(text, 13, tint);
        bold(view);
        view.setTextColor(new ColorStateList(new int[][]{{-android.R.attr.state_enabled}, {}},
            new int[]{soft, tint}));
        view.setGravity(Gravity.CENTER);
        view.setMinHeight(dp(34));
        view.setMaxLines(2);
        pad(view, 10, 5, 10, 5);
        view.setBackground(clickable(background, 7));
        view.setOnClickListener(v -> click.run());
        return view;
    }

    ImageView glyph(int drawable, int size, int tint) {
        ImageView image = new ImageView(this);
        image.setImageResource(drawable);
        image.setColorFilter(tint);
        image.setScaleType(ImageView.ScaleType.FIT_CENTER);
        image.setMaxWidth(dp(size));
        image.setMaxHeight(dp(size));
        image.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        return image;
    }

    FrameLayout icon(int drawable, String description, Runnable click) {
        return icon(drawable, description, 16, 38, 38, muted, click);
    }

    FrameLayout icon(int drawable, String description, int size, int width, int height, int color, Runnable click) {
        FrameLayout target = new FrameLayout(this);
        target.setMinimumWidth(dp(width));
        target.setMinimumHeight(dp(height));
        ImageView image = glyph(drawable, size, color);
        target.addView(image, new FrameLayout.LayoutParams(dp(size), dp(size), Gravity.CENTER));
        target.setBackground(clickable(Color.TRANSPARENT, 7));
        target.setContentDescription(description);
        target.setOnClickListener(v -> click.run());
        return target;
    }

    void tintIcon(FrameLayout button, int color) {
        ((ImageView) button.getChildAt(0)).setColorFilter(color);
    }

    void gap(LinearLayout layout, int height) { layout.addView(new View(this), new LinearLayout.LayoutParams(1, dp(height))); }

    void hgap(LinearLayout layout, int width) { layout.addView(new View(this), new LinearLayout.LayoutParams(dp(width), 1)); }

    LinearLayout scroll(LinearLayout parent) {
        ScrollView scroll = new ScrollView(this);
        scroll.setFillViewport(false);
        scroll.setOverScrollMode(View.OVER_SCROLL_NEVER);
        scroll.setVerticalScrollBarEnabled(false);
        LinearLayout content = column();
        content.setClipToPadding(false);
        scroll.addView(content, new ScrollView.LayoutParams(-1, -2));
        parent.addView(scroll, new LinearLayout.LayoutParams(-1, 0, 1));
        return content;
    }

    void toolbar(String name, Runnable back, View trailing) {
        LinearLayout bar = row();
        pad(bar, 6, 0, 6, 0);
        bar.addView(icon(R.drawable.lucide_chevron_left, t("返回", "Back"), back));
        TextView label = label(name, 16, ink);
        bold(label);
        bar.addView(label, new LinearLayout.LayoutParams(0, -1, 1));
        label.setGravity(Gravity.CENTER_VERTICAL);
        if (trailing != null) bar.addView(trailing);
        root.addView(bar, new LinearLayout.LayoutParams(-1, dp(44)));
    }

    private void inbox() {
        page = "inbox";
        message = "";
        base();
        LinearLayout bar = row();
        pad(bar, 6, 0, 6, 0);
        if (searchOpen) {
            bar.addView(icon(R.drawable.lucide_chevron_left, t("关闭搜索", "Close search"), this::closeSearch));
            LinearLayout search = row();
            search.setBackground(round(field, 7));
            pad(search, 8, 0, 0, 0);
            search.addView(glyph(R.drawable.lucide_search, 14, soft), new LinearLayout.LayoutParams(dp(14), dp(14)));
            hgap(search, 6);
            searchField = input(t("搜索邮件", "Search mail"), query);
            searchField.setBackgroundColor(Color.TRANSPARENT);
            searchField.setMinHeight(0);
            pad(searchField, 0, 0, 0, 0);
            searchField.setImeOptions(android.view.inputmethod.EditorInfo.IME_ACTION_SEARCH);
            search.addView(searchField, new LinearLayout.LayoutParams(0, -1, 1));
            FrameLayout clear = icon(R.drawable.lucide_x, t("清除搜索", "Clear search"), () -> searchField.setText(""));
            clear.setVisibility(query.isEmpty() ? View.INVISIBLE : View.VISIBLE);
            search.addView(clear, new LinearLayout.LayoutParams(dp(36), -1));
            bar.addView(search, new LinearLayout.LayoutParams(0, dp(34), 1));
            searchField.setOnEditorActionListener((v, id, event) -> {
                hideKeyboard();
                return true;
            });
            searchField.addTextChangedListener(new TextWatcher() {
                @Override public void beforeTextChanged(CharSequence s, int start, int count, int after) {}
                @Override public void onTextChanged(CharSequence s, int start, int before, int count) {
                    query = s.toString();
                    clear.setVisibility(query.isEmpty() ? View.INVISIBLE : View.VISIBLE);
                    handler.removeCallbacks(find);
                    handler.postDelayed(find, 180);
                }
                @Override public void afterTextChanged(Editable e) {}
            });
        } else {
            searchField = null;
            LinearLayout heading = row();
            title = label(folderName(), 16, ink);
            bold(title);
            oneLine(title);
            heading.addView(title, new LinearLayout.LayoutParams(-2, -2));
            subtitle = label("", 11, muted);
            subtitle.setBackground(round(field, 4));
            pad(subtitle, 4, 2, 4, 2);
            LinearLayout.LayoutParams countParams = new LinearLayout.LayoutParams(-2, -2);
            countParams.leftMargin = dp(6);
            heading.addView(subtitle, countParams);
            FrameLayout navigation = icon(R.drawable.lucide_panel_left_open, t("邮箱与文件夹", "Mailboxes and folders"), this::navigation);
            bar.addView(navigation);
            bar.addView(heading, new LinearLayout.LayoutParams(0, -1, 1));
            heading.setOnClickListener(v -> {
                if (!account.isEmpty() && accounts.containsKey(account)) copy(str(accounts.get(account), "email"));
                else navigation();
            });
            bar.addView(icon(R.drawable.lucide_search, t("搜索邮件", "Search mail"), this::startSearch));
        }
        syncButton = icon(R.drawable.lucide_refresh_cw, t("立即同步", "Sync now"), this::syncNow);
        if (!searchOpen) {
            bar.addView(syncButton);
            bar.addView(icon(R.drawable.lucide_plus, t("连接邮箱账号", "Connect mailbox"), () -> Preferences.add(this, null, null)));
            bar.addView(icon(R.drawable.lucide_settings, t("设置", "Settings"), () -> Preferences.show(this)));
        }
        bar.setId(R.id.inbox_toolbar);
        root.addView(bar, new LinearLayout.LayoutParams(-1, dp(44)));
        updateHead();

        LinearLayout filters = row();
        filters.setBackground(round(raised, 8));
        pad(filters, 2, 2, 2, 2);
        filters.setId(R.id.inbox_filters);
        addChips(filters, new String[]{"", "unread", "star", "attachment"},
            new String[]{t("全部", "All"), t("未读", "Unread"), t("星标", "Starred"), t("有附件", "Attachments")});
        LinearLayout.LayoutParams filterArea = new LinearLayout.LayoutParams(-1, dp(28));
        filterArea.setMargins(dp(8), 0, dp(8), dp(2));
        root.addView(filters, filterArea);

        list = new ListView(this);
        list.setId(R.id.mail_list);
        list.setSelector(new ColorDrawable(Color.TRANSPARENT));
        list.setDivider(null);
        list.setVerticalScrollBarEnabled(false);
        list.setOverScrollMode(View.OVER_SCROLL_NEVER);
        list.setClipToPadding(false);
        pad(list, 6, 2, 6, 6);
        adapter = new MailAdapter();
        mail.clear();
        list.setAdapter(adapter);
        list.setOnItemClickListener((parent, item, position, id) -> {
            if (position < mail.size()) {
                saveListPosition();
                openMessage(str(mail.get(position), "id"));
            }
        });
        list.setOnItemLongClickListener((parent, item, position, id) -> {
            if (position >= mail.size()) return false;
            mailActions(mail.get(position), false);
            return true;
        });
        PullToRefresh body = new PullToRefresh(this, list);
        pullToRefresh = body;
        body.setBackgroundColor(listBg);
        body.content.addView(list, new FrameLayout.LayoutParams(-1, -1));
        emptyView = column();
        emptyView.setGravity(Gravity.CENTER);
        pad(emptyView, 24, 16, 24, 16);
        ImageView emptyIcon = glyph(R.drawable.lucide_inbox, 24, soft);
        emptyView.addView(emptyIcon, new LinearLayout.LayoutParams(dp(24), dp(24)));
        gap(emptyView, 8);
        empty = label("", 13, muted);
        empty.setGravity(Gravity.CENTER);
        emptyView.addView(empty);
        gap(emptyView, 8);
        emptyAction = action(t("连接邮箱", "Connect mailbox"), onAccent, accent,
            () -> Preferences.add(this, null, null));
        emptyView.addView(emptyAction);
        body.content.addView(emptyView, new FrameLayout.LayoutParams(-1, -2, Gravity.CENTER));
        emptyView.setVisibility(View.GONE);
        topButton = icon(R.drawable.lucide_arrow_up, t("回到顶部", "Back to top"), 15, 34, 34, muted, () -> list.smoothScrollToPosition(0));
        topButton.setBackground(clickable(surface, 17));
        if (!settings().optBoolean("low_performance_mode")) topButton.setElevation(dp(3));
        FrameLayout.LayoutParams topParams = new FrameLayout.LayoutParams(dp(34), dp(34), Gravity.BOTTOM | Gravity.END);
        topParams.setMargins(0, 0, dp(12), dp(12));
        body.addView(topButton, topParams);
        topButton.setVisibility(View.GONE);
        list.setOnScrollListener(new AbsListView.OnScrollListener() {
            @Override public void onScrollStateChanged(AbsListView view, int state) {}
            @Override public void onScroll(AbsListView view, int first, int visible, int size) {
                topButton.setVisibility(first > 3 ? View.VISIBLE : View.GONE);
                if (initialList && visible > 0 && first + visible + 12 >= size && size < total) loadList(false, true);
            }
        });
        root.addView(body, new LinearLayout.LayoutParams(-1, 0, 1));
        root.setFocusableInTouchMode(true);
        root.requestFocus();
        initialList = false;
        loading = false;
        loadList(true, true);
    }

    private void startSearch() {
        searchOpen = true;
        saveListPosition();
        inbox();
        EditText field = searchField;
        field.requestFocus();
        field.setSelection(field.length());
        field.post(() -> {
            if (field == searchField && field.hasFocus())
                ((InputMethodManager) getSystemService(INPUT_METHOD_SERVICE)).showSoftInput(field, InputMethodManager.SHOW_IMPLICIT);
        });
    }

    private void closeSearch() {
        hideKeyboard();
        handler.removeCallbacks(find);
        query = "";
        searchOpen = false;
        inbox();
    }

    private void addChips(LinearLayout holder, String[] ids, String[] names) {
        holder.removeAllViews();
        for (int i = 0; i < ids.length; i++) {
            String id = ids[i];
            boolean selected = id.equals(filter);
            TextView chip = action(names[i], selected ? ink : muted, selected ? surface : Color.TRANSPARENT, () -> {
                filter = id;
                addChips(holder, ids, names);
                loadList(true, false);
            });
            chip.setTextSize(12);
            if (!selected) chip.setTypeface(Typeface.DEFAULT);
            chip.setMinHeight(0);
            chip.setSelected(selected);
            pad(chip, 4, 0, 4, 0);
            LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(0, -1, 1);
            if (i != 0) params.leftMargin = dp(2);
            holder.addView(chip, params);
        }
    }

    void navigation() {
        hideKeyboard();
        LinearLayout content = column();
        pad(content, 8, 10, 8, 8);
        FlatControls.Overlay sheet = sheet(content);
        TextView header = label(t("邮箱与文件夹", "Mailboxes and folders"), 15, ink);
        bold(header);
        pad(header, 8, 2, 8, 7);
        content.addView(header);
        String[] folders = {"inbox", "unread", "star", "archive", "all"};
        int[] symbols = {R.drawable.lucide_inbox, R.drawable.lucide_mail, R.drawable.lucide_star,
            R.drawable.lucide_archive, R.drawable.lucide_files};
        JSONArray counts = array(state, "counts");
        int[] totals = {counts.optInt(0), counts.optInt(1), counts.optInt(2),
            counts.optInt(3) - counts.optInt(0), counts.optInt(3)};
        for (int i = 0; i < folders.length; i++) {
            String f = folders[i];
            boolean active = f.equals(folder) && account.isEmpty();
            content.addView(navigationRow(glyph(symbols[i], 15, active ? ink : muted),
                folderName(f, ""), totals[i], active, () -> {
                    sheet.dismiss();
                    select(f, "");
                }));
        }
        Set<String> pinned = new HashSet<>();
        JSONArray pins = array(settings(), "pinned_sidebar_accounts");
        for (int i = 0; i < pins.length(); i++) pinned.add(pins.optString(i));
        JSONArray data = array(state, "accounts");
        ArrayList<JSONObject> entries = new ArrayList<>();
        for (int i = 0; i < data.length(); i++) entries.add(item(data, i));
        Collections.sort(entries, (a, b) -> Boolean.compare(pinned.contains(str(b, "id")), pinned.contains(str(a, "id"))));
        if (!entries.isEmpty()) {
            TextView divider = label(t("邮箱账号", "Accounts"), 12, soft);
            pad(divider, 8, 10, 8, 4);
            content.addView(divider);
        }
        for (JSONObject item : entries) {
            String id = str(item, "id");
            LinearLayout cell = navigationRow(providerIcon(str(item, "provider"), 15), str(item, "email"),
                item.optInt("unread_count"), id.equals(account), () -> {
                    sheet.dismiss();
                    select("inbox", id);
                });
            cell.setOnLongClickListener(v -> {
                sheet.dismiss();
                Preferences.accountMenu(this, item);
                return true;
            });
            content.addView(cell);
        }
        gap(content, 6);
        content.addView(navigationRow(glyph(R.drawable.lucide_settings, 15, muted),
            t("管理账号", "Manage accounts"), 0, false, () -> {
                sheet.dismiss();
                Preferences.accounts(this);
            }));
        sheet.show();
    }

    private LinearLayout navigationRow(ImageView symbol, String name, int count, boolean active, Runnable click) {
        LinearLayout row = row();
        pad(row, 8, 0, 8, 0);
        row.setMinimumHeight(dp(34));
        row.setBackground(clickable(active ? selected : Color.TRANSPARENT, 6));
        row.addView(symbol, new LinearLayout.LayoutParams(dp(15), dp(15)));
        hgap(row, 7);
        TextView text = label(name, 13, active ? ink : muted);
        oneLine(text);
        row.addView(text, new LinearLayout.LayoutParams(0, -2, 1));
        if (count > 0) {
            hgap(row, 5);
            row.addView(label(String.valueOf(count), 11, soft));
        }
        row.setSelected(active);
        row.setOnClickListener(v -> click.run());
        return row;
    }

    FlatControls.Overlay sheet(LinearLayout content) {
        return new FlatControls.Overlay(this, content, null);
    }

    private FlatControls.Overlay popup(LinearLayout content, View anchor) {
        return new FlatControls.Overlay(this, content, anchor);
    }

    TextView option(String text, boolean selected, Runnable click) {
        TextView view = action(text, ink, selected ? this.selected : Color.TRANSPARENT, click);
        view.setGravity(Gravity.CENTER_VERTICAL | Gravity.START);
        view.setMaxLines(2);
        view.setEllipsize(TextUtils.TruncateAt.END);
        return view;
    }

    void select(String folder, String account) {
        hideKeyboard();
        this.folder = folder;
        this.account = account;
        filter = "";
        query = "";
        searchOpen = false;
        savedListPosition = 0;
        savedListTop = 0;
        inbox();
    }

    String folderName() { return folderName(folder, account); }
    String folderName(String folder, String account) {
        if (accounts.containsKey(account)) return str(accounts.get(account), "email");
        switch (folder) {
            case "unread": return t("未读邮件", "Unread");
            case "star": return t("星标邮件", "Starred");
            case "archive": return t("归档", "Archive");
            case "all": return t("全部邮件", "All mail");
            default: return t("收件箱", "Inbox");
        }
    }

    void saveListPosition() {
        if (list != null && list.getChildCount() > 0) {
            savedListPosition = list.getFirstVisiblePosition();
            savedListTop = list.getChildAt(0).getTop();
        }
    }

    void coreChanged() {
        handler.removeCallbacks(changed);
        handler.postDelayed(changed, 110);
    }

    void updateAccounts() {
        accounts.clear();
        JSONArray items = array(state, "accounts");
        for (int i = 0; i < items.length(); i++) {
            JSONObject row = item(items, i);
            accounts.put(str(row, "id"), row);
        }
    }

    void refresh(boolean rerenderPage) {
        rpc(COMMANDS, "state", object(), (value, error) -> {
            if (isDestroyed() || error != null) return;
            state = (JSONObject) value;
            updateAccounts();
            if (rerenderPage) {
                colors();
                rerender();
            } else if ("inbox".equals(page)) {
                updateHead();
                loadList(true, true);
            }
        });
    }

    private void updateHead() {
        JSONArray counts = array(state, "counts");
        int online = 0;
        boolean syncing = syncActive;
        for (JSONObject a : accounts.values()) {
            if ("ConnectedIdle".equals(str(a, "sync_state"))) online++;
            if ("Syncing".equals(str(a, "sync_state"))) syncing = true;
        }
        String status = syncing ? t("同步中", "Syncing") : (online > 0 ? t("在线", "Online") :
            (accounts.isEmpty() ? t("未连接邮箱", "No account connected") : t("待连接", "Waiting to connect")));
        int unread = counts.optInt(1);
        if (accounts.containsKey(account)) unread = accounts.get(account).optInt("unread_count");
        if (!searchOpen && title != null) {
            title.setContentDescription(folderName() + " · " + status + " · " + t(unread + " 封未读", unread + " unread"));
            subtitle.setText(String.valueOf(unread));
            subtitle.setVisibility(unread > 0 ? View.VISIBLE : View.GONE);
        }
        tintIcon(syncButton, syncing ? blue : muted);
    }

    private void loadList(boolean reset, boolean retainPosition) {
        if (!"inbox".equals(page) || (loading && !reset)) return;
        int task = ++generation;
        loading = true;
        int offset = reset ? 0 : mail.size();
        rpc(COMMANDS, "list", object("folder", folder, "filter", filter, "account", account,
            "search", query, "offset", offset), (value, error) -> {
            if (task != generation || !"inbox".equals(page) || isDestroyed()) return;
            loading = false;
            if (error != null) { empty.setText(error); emptyView.setVisibility(View.VISIBLE); emptyAction.setVisibility(View.GONE); return; }
            JSONObject result = (JSONObject) value;
            JSONArray messages = array(result, "messages");
            total = result.optInt("total");
            int pos = initialList && retainPosition ? list.getFirstVisiblePosition() : savedListPosition;
            int top = initialList && retainPosition && list.getChildCount() > 0 ? list.getChildAt(0).getTop() : savedListTop;
            if (reset) mail.clear();
            for (int i = 0; i < messages.length(); i++) mail.add(item(messages, i));
            adapter.notifyDataSetChanged();
            if (reset && !mail.isEmpty()) {
                int position = retainPosition ? Math.max(0, Math.min(pos, mail.size() - 1)) : 0;
                list.setSelectionFromTop(position, retainPosition ? top : 0);
            }
            initialList = true;
            if (mail.isEmpty()) {
                emptyView.setVisibility(View.VISIBLE);
                empty.setText(accounts.isEmpty() ? t("连接第一个邮箱，开始收信", "Connect your first mailbox")
                    : (!query.isEmpty() ? t("没有找到匹配邮件", "No matching messages") : t("这里还没有邮件", "No messages here yet")));
                emptyAction.setVisibility(accounts.isEmpty() ? View.VISIBLE : View.GONE);
            } else emptyView.setVisibility(View.GONE);
        });
    }

    void syncNow() {
        if (syncActive) return;
        int id = ++requestId;
        syncActive = true;
        syncFailed = false;
        pendingSync.clear();
        for (JSONObject item : accounts.values()) if (item.optBoolean("enabled")) pendingSync.add(str(item, "id"));
        if ("inbox".equals(page)) updateHead();
        rpc(COMMANDS, "sync", object("request", id), (value, error) -> {
            if (requestId != id) return;
            if (error != null || ((JSONArray) value).length() == 0) {
                finishSync();
                feedback(error == null ? t("请先启用邮箱", "Enable a mailbox first") : error);
                refresh(false);
            }
        });
        handler.postDelayed(() -> {
            if (syncActive && requestId == id) {
                finishSync();
                feedback(t("同步尚未完成", "Sync has not completed"));
                refresh(false);
            }
        }, 45000);
    }

    void syncCompleted(JSONObject event) {
        if (!syncActive || requestId != event.optInt("request")) return;
        pendingSync.remove(str(event, "id"));
        syncFailed |= !event.optBoolean("success");
        if (pendingSync.isEmpty()) {
            finishSync();
            feedback(syncFailed ? t("部分邮箱同步失败", "Some mailboxes failed to sync") : t("同步完成", "Sync complete"));
        }
        refresh(false);
    }

    private void finishSync() {
        syncActive = false;
        if (pullToRefresh != null) pullToRefresh.finishRefresh();
    }

    void openMessage(String id) {
        if ("inbox".equals(page)) saveListPosition();
        hideKeyboard();
        if (!id.equals(message)) plainMode = false;
        message = id;
        Reader.show(this, id, true);
    }

    void mailActions(JSONObject message, boolean reader) {
        String id = str(message, "id");
        boolean read = message.optBoolean("is_read");
        boolean starred = message.optBoolean("is_starred");
        boolean archived = message.optBoolean("is_archived");
        String[] labels = {read ? t("标为未读", "Mark unread") : t("标为已读", "Mark read"),
            starred ? t("取消星标", "Remove star") : t("添加星标", "Star"),
            archived ? t("取消归档", "Unarchive") : t("归档邮件", "Archive"),
            t("复制主题", "Copy subject"), t("复制发件人", "Copy sender")};
        choose(t("邮件操作", "Message actions"), labels, index -> {
            switch (index) {
                case 0: mailChange("read", id, !read, reader); break;
                case 1: mailChange("star", id, !starred, reader); break;
                case 2: mailChange("archive", id, !archived, reader); break;
                case 3: copy(str(message, "subject")); break;
                case 4: copy(str(message, "from_addr")); break;
            }
        });
    }

    void mailChange(String operation, String id, boolean enable, boolean reader) {
        rpc(COMMANDS, operation, object("id", id, "enabled", enable), (value, error) -> {
            if (error != null) feedback(error);
            else if (reader && "reader".equals(page) && id.equals(message)) {
                if ("archive".equals(operation)) inbox();
                else Reader.show(this, id, false);
                refresh(false);
            } else refresh(false);
        });
    }

    void hideKeyboard() {
        View view = getCurrentFocus();
        if (view != null) {
            ((InputMethodManager) getSystemService(INPUT_METHOD_SERVICE)).hideSoftInputFromWindow(view.getWindowToken(), 0);
            view.clearFocus();
        }
    }

    EditText input(String hint, String text) {
        EditText input = new EditText(this);
        input.setSingleLine(true);
        input.setTextSize(13);
        input.setTextColor(ink);
        input.setHintTextColor(soft);
        input.setHint(hint);
        input.setText(text);
        input.setBackground(round(field, 7));
        pad(input, 9, 5, 9, 5);
        input.setMinHeight(dp(36));
        styleTextEditing(input);
        installEditingMenu(input);
        if (Build.VERSION.SDK_INT >= 29) input.setTextCursorDrawable(cursor());
        return input;
    }

    void styleTextEditing(TextView field) {
        field.setHighlightColor(accentWash);
        if (Build.VERSION.SDK_INT >= 29) {
            field.setTextSelectHandle(selectionHandle());
            field.setTextSelectHandleLeft(selectionHandle());
            field.setTextSelectHandleRight(selectionHandle());
        }
    }

    private Drawable selectionHandle() {
        GradientDrawable handle = round(accent, 8);
        handle.setSize(dp(13), dp(13));
        return handle;
    }

    void installEditingMenu(TextView text) {
        android.view.ActionMode.Callback callback = new android.view.ActionMode.Callback() {
            private LinearLayout strip;
            private ActionMode activeMode;
            private final Runnable removeStrip = () -> {
                if (strip != null && strip.getParent() instanceof FrameLayout)
                    ((FrameLayout) strip.getParent()).removeView(strip);
                strip = null;
            };

            @Override public boolean onCreateActionMode(ActionMode mode, Menu menu) {
                activeMode = mode;
                menu.clear();
                text.post(() -> render(mode));
                return true;
            }

            @Override public boolean onPrepareActionMode(ActionMode mode, Menu menu) {
                menu.clear();
                text.post(() -> render(mode));
                return true;
            }

            @Override public boolean onActionItemClicked(ActionMode mode, MenuItem item) { return false; }

            @Override public void onDestroyActionMode(ActionMode mode) {
                activeMode = null;
                removeStrip.run();
            }

            private int lower() { return Math.min(text.length(), Math.max(0, Math.min(text.getSelectionStart(), text.getSelectionEnd()))); }
            private int upper() { return Math.min(text.length(), Math.max(text.getSelectionStart(), text.getSelectionEnd())); }

            private void render(ActionMode mode) {
                if (mode != activeMode) return;
                removeStrip.run();
                if (!text.isAttachedToWindow() || overlay != null || text.getLayout() == null) return;
                boolean edit = text instanceof EditText;
                boolean password = text.getTransformationMethod() instanceof android.text.method.PasswordTransformationMethod;
                boolean hasSelection = upper() > lower();
                LinearLayout actions = row();
                pad(actions, 3, 2, 3, 2);
                actions.setBackground(round(surface, 7));
                if (!settings().optBoolean("low_performance_mode")) actions.setElevation(dp(7));
                if (hasSelection && !password) {
                    actions.addView(action(t("复制", "Copy"), ink, Color.TRANSPARENT, () -> {
                        copy(text.getText().subSequence(lower(), upper()).toString());
                        mode.finish();
                    }));
                    if (edit) actions.addView(action(t("剪切", "Cut"), ink, Color.TRANSPARENT, () -> {
                        int start = lower(), end = upper();
                        if (end > start) {
                            copy(text.getText().subSequence(start, end).toString());
                            ((EditText) text).getText().delete(start, end);
                        }
                        mode.finish();
                    }));
                }
                if (edit) actions.addView(action(t("粘贴", "Paste"), ink, Color.TRANSPARENT, () -> {
                    text.onTextContextMenuItem(android.R.id.paste);
                    mode.finish();
                }));
                if (text.length() > 0 && (lower() > 0 || upper() != text.length())) {
                    actions.addView(action(t("全选", "Select all"), ink, Color.TRANSPARENT,
                        () -> text.onTextContextMenuItem(android.R.id.selectAll)));
                }
                if (actions.getChildCount() == 0) return;

                int[] at = new int[2], origin = new int[2];
                text.getLocationOnScreen(at);
                frame.getLocationOnScreen(origin);
                android.text.Layout layout = text.getLayout();
                int line = layout.getLineForOffset(Math.min(lower(), text.length()));
                int height = frame.getHeight() - frame.getPaddingTop() - frame.getPaddingBottom();
                int width = frame.getWidth() - frame.getPaddingLeft() - frame.getPaddingRight();
                int y = at[1] - origin[1] - frame.getPaddingTop() - text.getScrollY()
                    + text.getTotalPaddingTop() + layout.getLineTop(line);
                int selectionX = at[0] - origin[0] - frame.getPaddingLeft() + text.getTotalPaddingLeft()
                    + Math.round(layout.getPrimaryHorizontal(lower()));
                actions.measure(View.MeasureSpec.makeMeasureSpec(width, View.MeasureSpec.AT_MOST),
                    View.MeasureSpec.makeMeasureSpec(height, View.MeasureSpec.AT_MOST));
                int barWidth = actions.getMeasuredWidth(), barHeight = actions.getMeasuredHeight();
                FrameLayout.LayoutParams p = new FrameLayout.LayoutParams(-2, -2, Gravity.TOP | Gravity.LEFT);
                p.leftMargin = Math.max(dp(6), Math.min(selectionX - barWidth / 2, width - barWidth - dp(6)));
                int proposed = y - barHeight - dp(6);
                if (proposed < dp(2)) proposed = y + layout.getLineBottom(line) - layout.getLineTop(line) + dp(6);
                p.topMargin = Math.max(dp(2), Math.min(proposed, height - barHeight - dp(2)));
                frame.addView(actions, p);
                strip = actions;
            }
        };
        text.setCustomSelectionActionModeCallback(callback);
        if (Build.VERSION.SDK_INT >= 23 && text instanceof EditText) text.setCustomInsertionActionModeCallback(callback);
    }

    private Drawable cursor() {
        GradientDrawable cursor = round(accent, 1);
        cursor.setSize(dp(2), dp(16));
        return cursor;
    }

    void feedback(String message) {
        if (isDestroyed() || message == null || message.isEmpty() || frame == null) return;
        FrameLayout host = frame;
        if (statusToast != null) host.removeView(statusToast);
        TextView notice = label(message, 12, ink);
        notice.setMaxLines(3);
        notice.setEllipsize(TextUtils.TruncateAt.END);
        notice.setGravity(Gravity.CENTER);
        pad(notice, 12, 7, 12, 7);
        notice.setBackground(round(surface, 9));
        if (!settings().optBoolean("low_performance_mode")) notice.setElevation(dp(5));
        FrameLayout.LayoutParams p = new FrameLayout.LayoutParams(-2, -2, Gravity.BOTTOM | Gravity.CENTER_HORIZONTAL);
        p.setMargins(dp(16), 0, dp(16), dp(14));
        host.addView(notice, p);
        statusToast = notice;
        notice.announceForAccessibility(message);
        handler.postDelayed(() -> {
            host.removeView(notice);
            if (statusToast == notice) statusToast = null;
        }, 2200);
    }

    void copy(String value) {
        if (value.isEmpty()) return;
        ((android.content.ClipboardManager) getSystemService(CLIPBOARD_SERVICE)).setPrimaryClip(ClipData.newPlainText("iMail", value));
        feedback(t("已复制", "Copied"));
    }

    private LinearLayout dialogContent(String title) {
        LinearLayout content = column();
        pad(content, 14, 14, 14, 12);
        if (!title.isEmpty()) {
            TextView heading = label(title, 15, ink);
            bold(heading);
            pad(heading, 2, 0, 2, 0);
            content.addView(heading);
            gap(content, 8);
        }
        return content;
    }

    void messageBox(String title, String message) {
        confirm(title, message, t("确定", "OK"), null);
    }

    void confirm(String title, String message, String button, Runnable click) {
        if (isFinishing() || isDestroyed()) return;
        LinearLayout content = dialogContent(title);
        TextView description = label(message, 13, muted);
        description.setLineSpacing(dp(3), 1);
        pad(description, 2, 0, 2, 0);
        content.addView(description);
        gap(content, 12);
        LinearLayout buttons = row();
        buttons.setGravity(Gravity.END | Gravity.CENTER_VERTICAL);
        FlatControls.Overlay modal = sheet(content);
        if (click != null) {
            buttons.addView(action(t("取消", "Cancel"), muted, field, modal::dismiss));
            hgap(buttons, 6);
        }
        buttons.addView(action(button, onAccent, accent, () -> {
            modal.dismiss();
            if (click != null) click.run();
        }));
        content.addView(buttons);
        modal.show();
    }

    interface Selection { void accept(int index); }

    void choose(String title, String[] choices, Selection selected) {
        choices(title, choices, -1, null, selected);
    }

    void choices(String title, String[] choices, int checked, View anchor, Selection selected) {
        if (isFinishing() || isDestroyed()) return;
        LinearLayout content = anchor == null ? dialogContent(title) : column();
        if (anchor != null) pad(content, 4, 4, 4, 4);
        FlatControls.Overlay menu = anchor == null ? sheet(content) : popup(content, anchor);
        for (int i = 0; i < choices.length; i++) {
            int position = i;
            LinearLayout row = row();
            pad(row, 8, 0, 8, 0);
            row.setMinimumHeight(dp(32));
            row.setBackground(clickable(i == checked ? this.selected : Color.TRANSPARENT, 5));
            TextView text = label(choices[i], 13, ink);
            row.addView(text, new LinearLayout.LayoutParams(0, -2, 1));
            if (i == checked) {
                hgap(row, 6);
                row.addView(glyph(R.drawable.lucide_check, 13, muted),
                    new LinearLayout.LayoutParams(dp(13), dp(13)));
            }
            row.setContentDescription(choices[i]);
            row.setSelected(i == checked);
            row.setOnClickListener(v -> {
                menu.dismiss();
                selected.accept(position);
            });
            content.addView(row);
            if (i + 1 < choices.length) gap(content, 2);
        }
        menu.show();
    }

    void openBrowser(String url) {
        if (!url.startsWith("https://") && !url.startsWith("http://")) return;
        try { startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(url)).addCategory(Intent.CATEGORY_BROWSABLE)); }
        catch (ActivityNotFoundException e) { feedback(t("找不到浏览器", "No browser available")); }
    }

    void askNotificationPermission() {
        if (Build.VERSION.SDK_INT >= 33 && !notificationPermission())
            requestPermissions(new String[]{Manifest.permission.POST_NOTIFICATIONS}, 52);
        else if (Build.VERSION.SDK_INT >= 24 && !getSystemService(android.app.NotificationManager.class).areNotificationsEnabled())
            notificationSettings(null);
    }

    private void stopAudition() {
        if (audition != null) {
            audition.release();
            audition = null;
        }
    }

    void auditionSound(String sound) {
        stopAudition();
        try {
            audition = new android.media.MediaPlayer();
            audition.setAudioAttributes(new android.media.AudioAttributes.Builder()
                .setUsage(android.media.AudioAttributes.USAGE_MEDIA)
                .setContentType(android.media.AudioAttributes.CONTENT_TYPE_SONIFICATION).build());
            audition.setDataSource(this, soundUri(sound));
            audition.setOnPreparedListener(player -> { if (player == audition) player.start(); });
            audition.setOnCompletionListener(player -> { if (player == audition) stopAudition(); });
            audition.setOnErrorListener((player, what, extra) -> {
                if (player == audition) {
                    stopAudition();
                    feedback(t("无法播放提示音", "Could not play this sound"));
                }
                return true;
            });
            audition.prepareAsync();
        } catch (java.io.IOException | RuntimeException error) {
            stopAudition();
            feedback(t("无法播放提示音", "Could not play this sound"));
        }
    }

    void notificationSettings(String channel) {
        Intent intent;
        if (Build.VERSION.SDK_INT >= 26) {
            intent = new Intent(channel == null ? android.provider.Settings.ACTION_APP_NOTIFICATION_SETTINGS :
                android.provider.Settings.ACTION_CHANNEL_NOTIFICATION_SETTINGS)
                .putExtra(android.provider.Settings.EXTRA_APP_PACKAGE, getPackageName());
            if (channel != null) intent.putExtra(android.provider.Settings.EXTRA_CHANNEL_ID, channel);
        } else intent = new Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
            Uri.fromParts("package", getPackageName(), null));
        startActivity(intent);
    }

    void previewNotification(String sound) {
        if (!notificationPermission()) {
            pendingPreview = sound;
            askNotificationPermission();
            return;
        }
        android.app.NotificationManager manager = getSystemService(android.app.NotificationManager.class);
        if (Build.VERSION.SDK_INT >= 24 && !manager.areNotificationsEnabled()) { notificationSettings(null); return; }
        String channel = mailChannel(sound);
        if (Build.VERSION.SDK_INT >= 26 && manager.getNotificationChannel(channel).getImportance() == 0) {
            notificationSettings(channel);
            return;
        }
        postMail(object("subject", t("新邮件通知预览", "New mail preview"), "from", "iMail",
            "snippet", t("这是一条测试通知", "This is a test notification")), sound, true);
    }

    @Override public void onRequestPermissionsResult(int request, String[] permissions, int[] results) {
        super.onRequestPermissionsResult(request, permissions, results);
        if (request != 52) return;
        String sound = pendingPreview;
        pendingPreview = null;
        if (notificationPermission()) {
            if (sound != null) previewNotification(sound);
        } else if (results.length > 0) {
            confirm(t("系统通知权限", "Notification permission"), t("允许 iMail 发送通知后即可显示新邮件横幅。",
                "Allow iMail notifications to show new mail banners."), t("系统设置", "System settings"),
                () -> notificationSettings(null));
        }
    }

    static String date(long epoch, boolean full) {
        if (epoch <= 0) return "";
        Date when = new Date(epoch * 1000);
        Calendar now = Calendar.getInstance(), date = Calendar.getInstance();
        date.setTime(when);
        String pattern = full ? "yyyy-MM-dd HH:mm" :
            (now.get(Calendar.YEAR) != date.get(Calendar.YEAR) ? "yyyy-MM-dd" :
                (now.get(Calendar.DAY_OF_YEAR) == date.get(Calendar.DAY_OF_YEAR) ? "HH:mm" : "MM/dd"));
        return new SimpleDateFormat(pattern, Locale.getDefault()).format(when);
    }

    String subject(JSONObject message) {
        String value = str(message, "subject");
        return value.isEmpty() ? t("无主题", "No subject") : value;
    }

    void styleProvider(ImageView view, String provider, int size) {
        int background, foreground;
        switch (provider) {
            case "Gmail": background = dark ? 0x26ea4335 : 0x16ea4335; foreground = dark ? 0xfff87171 : 0xffea4335; break;
            case "QqMail": background = dark ? 0x2612b7f5 : 0x1812b7f5; foreground = dark ? 0xff38bdf8 : 0xff0b9cd8; break;
            case "Outlook": background = dark ? 0x280078d4 : 0x180078d4; foreground = dark ? 0xff60a5fa : 0xff0078d4; break;
            case "NetEase163": background = dark ? 0x26e11d48 : 0x16d93025; foreground = dark ? 0xfffb7185 : 0xffd93025; break;
            case "ICloud": background = Color.BLACK; foreground = Color.WHITE; break;
            case "ChinaMobile139": background = dark ? 0x2c0085d4 : 0x180085d4; foreground = dark ? 0xff61c7f4 : 0xff0074b4; break;
            default: background = field; foreground = muted; break;
        }
        view.setImageResource(providerAsset(provider));
        view.setColorFilter(foreground);
        GradientDrawable bubble = round(background, size / 2f);
        if ("ICloud".equals(provider) && dark) bubble.setStroke(Math.max(1, dp(.5f)), 0x26ffffff);
        view.setBackground(bubble);
        int inset = dp(size == 15 ? 2.75f : (size * .18f));
        view.setPadding(inset, inset, inset, inset);
        view.setContentDescription(provider.equals("QqMail") ? t("QQ 邮箱", "QQ Mail") :
            (provider.equals("NetEase163") ? t("网易邮箱", "NetEase Mail") :
            (provider.equals("ICloud") ? "iCloud Mail" :
            (provider.equals("ChinaMobile139") ? t("中国移动 139 邮箱", "China Mobile 139 Mail") :
            (provider.isEmpty() || provider.equals("CustomImap") ? t("通用 IMAP", "Custom IMAP") : provider)))));
    }

    ImageView providerIcon(String provider, int size) {
        ImageView view = new ImageView(this);
        styleProvider(view, provider, size);
        return view;
    }

    int providerAsset(String provider) {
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

    private final class MailAdapter extends BaseAdapter {
        @Override public int getCount() { return mail.size(); }
        @Override public JSONObject getItem(int i) { return mail.get(i); }
        @Override public long getItemId(int i) {
            return i >= 0 && i < getCount() ? str(getItem(i), "id").hashCode() : AdapterView.INVALID_ROW_ID;
        }
        @Override public boolean hasStableIds() { return true; }
        @Override public View getView(int index, View convert, ViewGroup parent) {
            MailRow holder;
            if (convert == null) { holder = new MailRow(); convert = holder.outer; convert.setTag(holder); }
            else holder = (MailRow) convert.getTag();
            holder.bind(getItem(index));
            return convert;
        }
    }

    private final class MailRow {
        final LinearLayout outer = column();
        final LinearLayout card = row();
        final ImageView avatar = providerIcon("", 15);
        final View avatarGap = new View(MainActivity.this);
        final TextView sender = label("", 13, ink), when = label("", 11, soft);
        final TextView subject = label("", 13, ink), preview = label("", 12, soft);
        final View dot = new View(MainActivity.this);
        final ImageView attachment = glyph(R.drawable.lucide_paperclip, 12, soft);
        final FrameLayout star = icon(R.drawable.lucide_star, "", 13, 32, 24, soft, this::toggleStar);
        String id;
        boolean starred;

        MailRow() {
            pad(outer, 0, 1, 0, 1);
            outer.addView(card, new LinearLayout.LayoutParams(-1, -2));
            card.setGravity(Gravity.TOP);
            pad(card, 4, 7, 4, 7);
            card.setMinimumHeight(dp(74));
            card.setBackground(clickable(Color.TRANSPARENT, 8));
            LinearLayout.LayoutParams dotParams = new LinearLayout.LayoutParams(dp(6), dp(6));
            dotParams.topMargin = dp(5);
            card.addView(dot, dotParams);
            hgap(card, 7);

            LinearLayout copy = column();
            card.addView(copy, new LinearLayout.LayoutParams(0, -2, 1));
            LinearLayout top = row();
            top.setMinimumHeight(dp(18));
            pad(top, 0, 0, 6, 0);
            avatar.setId(R.id.provider_badge);
            top.addView(avatar, new LinearLayout.LayoutParams(dp(15), dp(15)));
            top.addView(avatarGap, new LinearLayout.LayoutParams(dp(5.5f), 1));
            oneLine(sender);
            top.addView(sender, new LinearLayout.LayoutParams(0, -2, 1));
            hgap(top, 8);
            top.addView(when);
            copy.addView(top);

            LinearLayout title = row();
            oneLine(subject);
            title.addView(subject, new LinearLayout.LayoutParams(0, -2, 1));
            hgap(title, 4);
            title.addView(attachment, new LinearLayout.LayoutParams(dp(12), dp(12)));
            star.setFocusable(false);
            title.addView(star, new LinearLayout.LayoutParams(dp(32), dp(24)));
            copy.addView(title);
            oneLine(preview);
            copy.addView(preview);
        }

        private void toggleStar() {
            if (id != null) mailChange("star", id, !starred, false);
        }

        void bind(JSONObject mail) {
            this.id = str(mail, "id");
            this.starred = mail.optBoolean("is_starred");
            styleProvider(avatar, str(mail, "account_provider"), 15);
            int avatarVisibility = account.isEmpty() ? View.VISIBLE : View.GONE;
            avatar.setVisibility(avatarVisibility);
            avatarGap.setVisibility(avatarVisibility);
            String from = str(mail, "from_name");
            sender.setText(from.isEmpty() ? str(mail, "from_addr") : from);
            boolean unread = !mail.optBoolean("is_read");
            sender.setTypeface(Typeface.create(unread ? "sans-serif-medium" : "sans-serif", Typeface.NORMAL));
            subject.setTypeface(Typeface.create(unread ? "sans-serif-medium" : "sans-serif", Typeface.NORMAL));
            subject.setTextColor(unread ? ink : muted);
            subject.setText(subject(mail));
            preview.setText(str(mail, "snippet"));
            when.setText(date(mail.optLong("date_ts"), false));
            attachment.setVisibility(mail.optBoolean("has_attachments") ? View.VISIBLE : View.GONE);
            tintIcon(star, starred ? gold : soft);
            star.setContentDescription(starred ? t("取消星标", "Remove star") : t("添加星标", "Star"));
            dot.setBackground(round(unread ? blue : Color.TRANSPARENT, 3));
        }
    }

    private void oneLine(TextView v) {
        v.setMaxLines(1);
        v.setEllipsize(TextUtils.TruncateAt.END);
    }
}
