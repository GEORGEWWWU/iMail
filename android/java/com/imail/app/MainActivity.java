package com.imail.app;

import android.Manifest;
import android.app.*;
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
    TextView title, subtitle, syncButton;
    ListView list;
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
    int bg, surface, raised, ink, muted, soft, accent, accentWash, onAccent, danger;
    int generation, readerGeneration, total, requestId, savedListPosition, savedListTop;
    View banner;
    TextView topButton;
    private final Runnable changed = () -> refresh(false);
    private final Runnable find = () -> loadList(true, false);

    @Override public void onCreate(Bundle saved) {
        super.onCreate(saved);
        Engine.activity = this;
        if (saved != null) {
            folder = saved.getString("folder", "inbox");
            filter = saved.getString("filter", "");
            query = saved.getString("query", "");
            account = saved.getString("account", "");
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
        }
    }

    @Override protected void onStop() {
        super.onStop();
        isVisible = false;
        if (startupError == null && !settings().optBoolean("minimize_to_tray_on_close")) {
            rpc(COMMANDS, "pause", object(), (value, error) -> {});
        }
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
        if ("reader".equals(page) || !"inbox".equals(page)) inbox();
        else if (!query.isEmpty()) searchField.setText("");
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
        surface = dark ? 0xff17171a : 0xffffffff;
        raised = dark ? 0xff222226 : 0xffe9e9ec;
        ink = dark ? 0xfff6f6f7 : 0xff161618;
        muted = dark ? 0xffb1b1b8 : 0xff5c5c66;
        soft = dark ? 0xff777780 : 0xff73737d;
        accent = dark ? 0xff64d6a2 : 0xff168255;
        accentWash = dark ? 0xff203a31 : 0xffdcefe5;
        onAccent = dark ? 0xff122921 : 0xffffffff;
        danger = dark ? 0xffff9c9c : 0xffa42c35;
    }

    int dp(float n) { return Math.round(n * getResources().getDisplayMetrics().density); }

    void base() {
        frame = new FrameLayout(this);
        frame.setBackgroundColor(bg);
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
        banner = null;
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
        return new RippleDrawable(ColorStateList.valueOf(dark ? 0x20ffffff : 0x14000000),
            round(color, radius), round(0xffffffff, radius));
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
        TextView view = label(text, 14, tint);
        bold(view);
        view.setGravity(Gravity.CENTER);
        view.setMinHeight(dp(44));
        pad(view, 15, 9, 15, 9);
        view.setBackground(clickable(background, 16));
        view.setOnClickListener(v -> click.run());
        return view;
    }

    TextView icon(String glyph, String description, Runnable click) {
        TextView view = action(glyph, ink, Color.TRANSPARENT, click);
        view.setTextSize(24);
        view.setMinWidth(dp(44));
        pad(view, 6, 4, 6, 4);
        view.setContentDescription(description);
        return view;
    }

    void gap(LinearLayout layout, int height) { layout.addView(new View(this), new LinearLayout.LayoutParams(1, dp(height))); }

    void hgap(LinearLayout layout, int width) { layout.addView(new View(this), new LinearLayout.LayoutParams(dp(width), 1)); }

    LinearLayout scroll(LinearLayout parent) {
        ScrollView scroll = new ScrollView(this);
        scroll.setFillViewport(false);
        scroll.setVerticalScrollBarEnabled(false);
        LinearLayout content = column();
        content.setClipToPadding(false);
        scroll.addView(content, new ScrollView.LayoutParams(-1, -2));
        parent.addView(scroll, new LinearLayout.LayoutParams(-1, 0, 1));
        return content;
    }

    void toolbar(String name, Runnable back, View trailing) {
        LinearLayout bar = row();
        pad(bar, 12, 4, 12, 4);
        bar.addView(icon("‹", t("返回", "Back"), back), new LinearLayout.LayoutParams(dp(48), dp(48)));
        TextView label = label(name, 20, ink);
        bold(label);
        bar.addView(label, new LinearLayout.LayoutParams(0, dp(50), 1));
        label.setGravity(Gravity.CENTER_VERTICAL);
        if (trailing != null) bar.addView(trailing);
        root.addView(bar);
    }

    private void inbox() {
        page = "inbox";
        message = "";
        base();
        LinearLayout bar = row();
        pad(bar, 18, 6, 18, 7);
        ImageView logo = new ImageView(this);
        logo.setImageResource(R.drawable.imail);
        logo.setBackground(round(raised, 11));
        logo.setClipToOutline(true);
        logo.setContentDescription(t("邮箱与文件夹", "Mailboxes and folders"));
        logo.setOnClickListener(v -> navigation());
        bar.addView(logo, new LinearLayout.LayoutParams(dp(37), dp(37)));
        hgap(bar, 10);
        TextView wordmark = label("iMail", 23, ink);
        bold(wordmark);
        bar.addView(wordmark, new LinearLayout.LayoutParams(0, -2, 1));
        syncButton = icon("↻", t("立即同步", "Sync now"), this::syncNow);
        bar.addView(syncButton);
        bar.addView(icon("＋", t("连接邮箱账号", "Connect mailbox"), () -> Preferences.add(this, null, null)));
        root.addView(bar);
        LinearLayout head = column();
        pad(head, 21, 9, 21, 12);
        title = label(folderName(), 32, ink);
        bold(title);
        title.setMaxLines(2);
        title.setEllipsize(TextUtils.TruncateAt.END);
        title.setOnClickListener(v -> {
            if (!account.isEmpty() && accounts.containsKey(account)) copy(str(accounts.get(account), "email"));
            else navigation();
        });
        title.setOnLongClickListener(v -> {
            if (!account.isEmpty() && accounts.containsKey(account)) copy(str(accounts.get(account), "email"));
            else navigation();
            return true;
        });
        head.addView(title);
        subtitle = label("", 13, muted);
        gap(head, 6);
        head.addView(subtitle);
        root.addView(head);
        updateHead();

        LinearLayout search = row();
        search.setBackground(round(surface, 17));
        pad(search, 14, 0, 3, 0);
        TextView searchIcon = label("⌕", 23, muted);
        searchIcon.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        search.addView(searchIcon);
        hgap(search, 7);
        searchField = input(t("搜索发件人、主题和正文", "Search sender, subject and body"), query);
        searchField.setBackgroundColor(Color.TRANSPARENT);
        pad(searchField, 0, 0, 0, 0);
        searchField.setImeOptions(android.view.inputmethod.EditorInfo.IME_ACTION_SEARCH);
        search.addView(searchField, new LinearLayout.LayoutParams(0, dp(46), 1));
        TextView clear = icon("×", t("清除搜索", "Clear search"), () -> searchField.setText(""));
        clear.setVisibility(query.isEmpty() ? View.INVISIBLE : View.VISIBLE);
        search.addView(clear, new LinearLayout.LayoutParams(dp(42), dp(44)));
        LinearLayout.LayoutParams searchParams = new LinearLayout.LayoutParams(-1, -2);
        searchParams.setMargins(dp(18), 0, dp(18), 0);
        root.addView(search, searchParams);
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
                handler.postDelayed(find, 190);
            }
            @Override public void afterTextChanged(Editable e) {}
        });

        HorizontalScrollView filterScroll = new HorizontalScrollView(this);
        filterScroll.setHorizontalScrollBarEnabled(false);
        LinearLayout filters = row();
        pad(filters, 18, 3, 18, 3);
        addChips(filters, new String[]{"", "unread", "star", "attachment"},
            new String[]{t("全部", "All"), t("未读", "Unread"), t("星标", "Starred"), t("有附件", "Attachments")});
        filterScroll.addView(filters);
        root.addView(filterScroll);

        FrameLayout body = new FrameLayout(this);
        list = new ListView(this);
        list.setDivider(null);
        list.setVerticalScrollBarEnabled(false);
        list.setClipToPadding(false);
        pad(list, 14, 0, 14, 8);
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
        body.addView(list, new FrameLayout.LayoutParams(-1, -1));
        emptyView = column();
        emptyView.setGravity(Gravity.CENTER);
        pad(emptyView, 30, 22, 30, 22);
        ImageView emptyIcon = new ImageView(this);
        emptyIcon.setImageResource(R.drawable.ic_mail);
        emptyIcon.setColorFilter(accent);
        emptyIcon.setBackground(round(accentWash, 23));
        pad(emptyIcon, 15, 15, 15, 15);
        emptyView.addView(emptyIcon, new LinearLayout.LayoutParams(dp(56), dp(56)));
        gap(emptyView, 13);
        empty = label("", 16, muted);
        empty.setGravity(Gravity.CENTER);
        emptyView.addView(empty);
        gap(emptyView, 12);
        emptyAction = action(t("连接邮箱", "Connect mailbox"), onAccent, accent,
            () -> Preferences.add(this, null, null));
        emptyView.addView(emptyAction);
        body.addView(emptyView, new FrameLayout.LayoutParams(-1, -2, Gravity.CENTER));
        emptyView.setVisibility(View.GONE);
        topButton = icon("↑", t("回到顶部", "Back to top"), () -> list.smoothScrollToPosition(0));
        topButton.setBackground(clickable(surface, 18));
        if (!settings().optBoolean("low_performance_mode")) topButton.setElevation(dp(3));
        FrameLayout.LayoutParams topParams = new FrameLayout.LayoutParams(dp(45), dp(45), Gravity.BOTTOM | Gravity.END);
        topParams.setMargins(0, 0, dp(20), dp(12));
        body.addView(topButton, topParams);
        topButton.setVisibility(View.GONE);
        list.setOnScrollListener(new AbsListView.OnScrollListener() {
            @Override public void onScrollStateChanged(AbsListView view, int state) {}
            @Override public void onScroll(AbsListView view, int first, int visible, int size) {
                topButton.setVisibility(first > 3 ? View.VISIBLE : View.GONE);
                if (initialList && visible > 0 && first + visible + 12 >= size && size < total) loadList(false, true);
            }
        });
        final float[] down = {0f, 0f};
        list.setOnTouchListener((v, e) -> {
            if (e.getActionMasked() == MotionEvent.ACTION_DOWN) {
                down[0] = e.getY();
                down[1] = list.canScrollVertically(-1) ? 0 : 1;
            } else if (e.getActionMasked() == MotionEvent.ACTION_UP && down[1] == 1 && !list.canScrollVertically(-1)
                && e.getY() - down[0] > dp(90)) {
                syncNow();
                return true;
            }
            return false;
        });
        root.addView(body, new LinearLayout.LayoutParams(-1, 0, 1));
        nav();
        root.setFocusableInTouchMode(true);
        root.requestFocus();
        initialList = false;
        loading = false;
        loadList(true, true);
    }

    private void addChips(LinearLayout holder, String[] ids, String[] names) {
        holder.removeAllViews();
        for (int i = 0; i < ids.length; i++) {
            String id = ids[i];
            boolean selected = id.equals(filter);
            TextView chip = action(names[i], selected ? accent : muted, selected ? accentWash : Color.TRANSPARENT, () -> {
                filter = id;
                addChips(holder, ids, names);
                loadList(true, false);
            });
            holder.addView(chip);
            hgap(holder, 3);
        }
    }

    private void nav() {
        LinearLayout bar = row();
        pad(bar, 11, 2, 11, 6);
        bar.setBackgroundColor(bg);
        navTab(bar, R.drawable.nav_inbox, t("收件", "Inbox"), "inbox".equals(folder) && account.isEmpty(), () -> select("inbox", ""));
        navTab(bar, R.drawable.nav_star, t("星标", "Starred"), "star".equals(folder), () -> select("star", ""));
        navTab(bar, R.drawable.nav_accounts, t("邮箱", "Mailboxes"), !account.isEmpty(), this::navigation);
        navTab(bar, R.drawable.nav_settings, t("设置", "Settings"), false, () -> Preferences.show(this));
        root.addView(bar);
    }

    private void navTab(LinearLayout bar, int glyph, String name, boolean selected, Runnable action) {
        LinearLayout tab = column();
        tab.setGravity(Gravity.CENTER);
        tab.setMinimumHeight(dp(53));
        tab.setBackground(clickable(selected ? accentWash : Color.TRANSPARENT, 18));
        pad(tab, 3, 5, 3, 6);
        int tint = selected ? accent : muted;
        ImageView icon = new ImageView(this);
        icon.setImageResource(glyph);
        icon.setColorFilter(tint);
        tab.addView(icon, new LinearLayout.LayoutParams(dp(22), dp(22)));
        gap(tab, 3);
        TextView text = label(name, 11, tint);
        bold(text);
        text.setGravity(Gravity.CENTER);
        tab.addView(text, new LinearLayout.LayoutParams(-1, -2));
        tab.setContentDescription(name);
        tab.setSelected(selected);
        tab.setOnClickListener(v -> action.run());
        LinearLayout.LayoutParams p = new LinearLayout.LayoutParams(0, -2, 1);
        p.setMargins(dp(2), 0, dp(2), 0);
        bar.addView(tab, p);
    }

    void navigation() {
        hideKeyboard();
        LinearLayout content = column();
        pad(content, 18, 13, 18, 16);
        Dialog sheet = sheet(content);
        TextView header = label(t("邮箱与文件夹", "Mailboxes and folders"), 21, ink);
        bold(header);
        pad(header, 12, 5, 12, 10);
        content.addView(header);
        String[] folders = {"inbox", "unread", "star", "archive", "all"};
        for (String f : folders) content.addView(option(folderName(f, ""), folder.equals(f) && account.isEmpty(), () -> {
            sheet.dismiss();
            select(f, "");
        }));
        JSONObject configuration = settings();
        Set<String> pinned = new HashSet<>();
        JSONArray pins = array(configuration, "pinned_sidebar_accounts");
        for (int i = 0; i < pins.length(); i++) pinned.add(pins.optString(i));
        JSONArray data = array(state, "accounts");
        ArrayList<JSONObject> entries = new ArrayList<>();
        for (int i = 0; i < data.length(); i++) entries.add(item(data, i));
        Collections.sort(entries, (a, b) -> Boolean.compare(pinned.contains(str(b, "id")), pinned.contains(str(a, "id"))));
        if (!entries.isEmpty()) {
            TextView divider = label(t("邮箱账号", "ACCOUNTS"), 12, soft);
            pad(divider, 12, 12, 12, 4);
            content.addView(divider);
        }
        for (JSONObject item : entries) {
            String id = str(item, "id");
            String email = str(item, "email");
            TextView cell = option(email + "   " + item.optInt("unread_count"), id.equals(account), () -> {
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
        gap(content, 7);
        content.addView(action(t("管理账号", "Manage accounts"), accent, accentWash, () -> { sheet.dismiss(); Preferences.accounts(this); }));
        sheet.show();
    }

    Dialog sheet(LinearLayout content) {
        Dialog dialog = new Dialog(this);
        dialog.requestWindowFeature(Window.FEATURE_NO_TITLE);
        ScrollView scroll = new ScrollView(this);
        scroll.addView(content);
        scroll.setVerticalScrollBarEnabled(false);
        scroll.setBackground(round(surface, 26));
        dialog.setContentView(scroll);
        Window window = dialog.getWindow();
        if (window != null) {
            window.setBackgroundDrawable(new ColorDrawable(Color.TRANSPARENT));
            window.setGravity(Gravity.BOTTOM | Gravity.CENTER_HORIZONTAL);
            int w = Math.min(getResources().getDisplayMetrics().widthPixels - dp(16), dp(550));
            int maxHeight = Math.round(getResources().getDisplayMetrics().heightPixels * 0.81f);
            window.setLayout(w, -2);
            dialog.setOnShowListener(ignored -> {
                if (content.getChildCount() == 0) return;
                content.measure(View.MeasureSpec.makeMeasureSpec(w, View.MeasureSpec.EXACTLY),
                    View.MeasureSpec.makeMeasureSpec(0, View.MeasureSpec.UNSPECIFIED));
                window.setLayout(w, Math.min(content.getMeasuredHeight(), maxHeight));
            });
            window.addFlags(WindowManager.LayoutParams.FLAG_DIM_BEHIND);
            WindowManager.LayoutParams params = window.getAttributes();
            params.dimAmount = 0.32f;
            params.y = dp(9);
            window.setAttributes(params);
        }
        return dialog;
    }

    TextView option(String text, boolean selected, Runnable click) {
        TextView view = action(text, selected ? accent : ink, selected ? accentWash : Color.TRANSPARENT, click);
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
        subtitle.setText("●  " + status + "   ·   " + t(unread + " 封未读", unread + " unread"));
        syncButton.setTextColor(syncing ? accent : ink);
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
            if (reset) list.setSelectionFromTop(retainPosition ? Math.min(Math.max(0, mail.size() - 1), pos) : 0,
                retainPosition ? top : 0);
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
                syncActive = false;
                feedback(error == null ? t("请先启用邮箱", "Enable a mailbox first") : error);
                refresh(false);
            }
        });
        handler.postDelayed(() -> {
            if (syncActive && requestId == id) {
                syncActive = false;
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
            syncActive = false;
            feedback(syncFailed ? t("部分邮箱同步失败", "Some mailboxes failed to sync") : t("同步完成", "Sync complete"));
        }
        refresh(false);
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
        input.setTextSize(15);
        input.setTextColor(ink);
        input.setHintTextColor(soft);
        input.setHint(hint);
        input.setText(text);
        input.setBackground(round(raised, 12));
        pad(input, 13, 7, 13, 7);
        input.setMinHeight(dp(48));
        return input;
    }

    void feedback(String message) {
        if (!isDestroyed() && message != null) Toast.makeText(this, message, Toast.LENGTH_SHORT).show();
    }

    void copy(String value) {
        if (value.isEmpty()) return;
        ((android.content.ClipboardManager) getSystemService(CLIPBOARD_SERVICE)).setPrimaryClip(ClipData.newPlainText("iMail", value));
        if (Build.VERSION.SDK_INT < 33) feedback(t("已复制", "Copied"));
    }

    private AlertDialog.Builder dialog() {
        return new AlertDialog.Builder(this, dark ? android.R.style.Theme_Material_Dialog_Alert
            : android.R.style.Theme_Material_Light_Dialog_Alert);
    }

    void messageBox(String title, String message) {
        if (!isFinishing() && !isDestroyed()) dialog().setTitle(title).setMessage(message)
            .setPositiveButton(t("确定", "OK"), null).show();
    }

    void confirm(String title, String message, String button, Runnable click) {
        if (!isFinishing() && !isDestroyed()) dialog().setTitle(title).setMessage(message)
            .setNegativeButton(t("取消", "Cancel"), null).setPositiveButton(button, (d, w) -> click.run()).show();
    }

    interface Selection { void accept(int index); }

    void choose(String title, String[] choices, Selection selected) {
        if (!isFinishing() && !isDestroyed()) dialog().setTitle(title)
            .setItems(choices, (d, i) -> selected.accept(i)).show();
    }

    void openBrowser(String url) {
        if (!url.startsWith("https://") && !url.startsWith("http://")) return;
        try { startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(url)).addCategory(Intent.CATEGORY_BROWSABLE)); }
        catch (ActivityNotFoundException e) { feedback(t("找不到浏览器", "No browser available")); }
    }

    void askNotificationPermission() {
        if (Build.VERSION.SDK_INT >= 33 && !notificationPermission()) {
            requestPermissions(new String[]{Manifest.permission.POST_NOTIFICATIONS}, 52);
        }
    }

    void mailBanner(String subject, String from, String id) {
        if (frame == null || isFinishing()) return;
        if (banner != null) frame.removeView(banner);
        LinearLayout box = column();
        box.setBackground(clickable(surface, 20));
        if (!settings().optBoolean("low_performance_mode")) box.setElevation(dp(10));
        pad(box, 17, 12, 17, 14);
        TextView heading = label(t("新邮件", "New mail") + "  ·  " + from, 12, accent);
        bold(heading);
        box.addView(heading);
        gap(box, 6);
        TextView body = label(subject, 16, ink);
        body.setMaxLines(2);
        body.setEllipsize(TextUtils.TruncateAt.END);
        box.addView(body);
        FrameLayout.LayoutParams p = new FrameLayout.LayoutParams(-1, -2, Gravity.TOP);
        p.setMargins(dp(15), dp(8), dp(15), 0);
        frame.addView(box, p);
        banner = box;
        box.setOnClickListener(v -> { frame.removeView(box); if (!id.isEmpty()) openMessage(id); });
        handler.postDelayed(() -> {
            if (box.getParent() instanceof FrameLayout) ((FrameLayout) box.getParent()).removeView(box);
            if (banner == box) banner = null;
        }, 4000);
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

    int providerColor(String provider) {
        switch(provider) {
            case "Gmail": return dark ? 0xffffa38d : 0xffad4032;
            case "Outlook": return dark ? 0xff94c5ff : 0xff1465a5;
            case "QqMail": return accent;
            case "NetEase163": return dark ? 0xffffabae : 0xffac3b43;
            case "ICloud": return dark ? 0xffc1c8d2 : 0xff383e48;
            default: return muted;
        }
    }

    ImageView providerIcon(String provider, int background) {
        ImageView icon = new ImageView(this);
        int tint = providerColor(provider);
        icon.setImageResource(providerAsset(provider));
        icon.setColorFilter(tint);
        icon.setBackground(round(background, 24));
        pad(icon, 10, 10, 10, 10);
        return icon;
    }

    int providerAsset(String provider) {
        switch (provider) {
            case "Gmail": return R.drawable.provider_google;
            case "Outlook": return R.drawable.provider_outlook;
            case "QqMail": return R.drawable.provider_qq;
            case "NetEase163": return R.drawable.provider_netease;
            case "ICloud": return R.drawable.provider_icloud;
            default: return R.drawable.provider_imap;
        }
    }

    private final class MailAdapter extends BaseAdapter {
        @Override public int getCount() { return mail.size(); }
        @Override public JSONObject getItem(int i) { return mail.get(i); }
        @Override public long getItemId(int i) { return str(getItem(i), "id").hashCode(); }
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
        final ImageView avatar = providerIcon("", raised);
        final TextView sender = label("", 14, ink), when = label("", 11, soft);
        final TextView subject = label("", 16, ink), preview = label("", 13, muted);
        final View dot = new View(MainActivity.this);

        MailRow() {
            pad(outer, 3, 3, 3, 3);
            outer.addView(card, new LinearLayout.LayoutParams(-1, -2));
            pad(card, 12, 12, 12, 12);
            card.addView(avatar, new LinearLayout.LayoutParams(dp(39), dp(39)));
            hgap(card, 11);
            LinearLayout copy = column();
            card.addView(copy, new LinearLayout.LayoutParams(0, -2, 1));
            LinearLayout top = row();
            oneLine(sender);
            top.addView(sender, new LinearLayout.LayoutParams(0, -2, 1));
            hgap(top, 4);
            top.addView(when);
            copy.addView(top);
            gap(copy, 5);
            LinearLayout title = row();
            oneLine(subject);
            title.addView(subject, new LinearLayout.LayoutParams(0, -2, 1));
            dot.setBackground(round(accent, 10));
            LinearLayout.LayoutParams dotParams = new LinearLayout.LayoutParams(dp(7), dp(7));
            dotParams.leftMargin = dp(7);
            title.addView(dot, dotParams);
            copy.addView(title);
            gap(copy, 5);
            oneLine(preview);
            copy.addView(preview);
        }

        void bind(JSONObject mail) {
            String provider = str(mail, "account_provider");
            int tint = providerColor(provider);
            avatar.setImageResource(providerAsset(provider));
            avatar.setColorFilter(tint);
            avatar.setBackground(round((tint & 0xffffff) | (dark ? 0x35000000 : 0x18000000), 24));
            String from = str(mail, "from_name");
            sender.setText(from.isEmpty() ? str(mail, "from_addr") : from);
            boolean unread = !mail.optBoolean("is_read");
            sender.setTypeface(null, unread ? Typeface.BOLD : Typeface.NORMAL);
            subject.setTypeface(null, unread ? Typeface.BOLD : Typeface.NORMAL);
            subject.setText(subject(mail));
            preview.setText(str(mail, "snippet"));
            when.setText((mail.optBoolean("is_starred") ? "★  " : "") +
                (mail.optBoolean("has_attachments") ? "⌕  " : "") + date(mail.optLong("date_ts"), false));
            dot.setVisibility(unread ? View.VISIBLE : View.GONE);
            card.setBackground(clickable(surface, 16));
        }
    }

    private void oneLine(TextView v) {
        v.setMaxLines(1);
        v.setEllipsize(TextUtils.TruncateAt.END);
    }
}
