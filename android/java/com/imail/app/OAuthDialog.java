package com.imail.app;

import android.app.Dialog;
import android.graphics.Color;
import android.graphics.drawable.GradientDrawable;
import android.net.Uri;
import android.os.Build;
import android.util.Log;
import android.view.*;
import android.webkit.*;
import android.widget.*;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import static com.imail.app.Engine.*;

final class OAuthDialog {
    static void show(MainActivity ui, String authUrl) {
        if (ui.isDestroyed() || ui.isFinishing()) return;
        int callbackPort = extractRedirectPort(authUrl);
        Dialog dialog = new Dialog(ui, android.R.style.Theme_DeviceDefault_NoActionBar);

        LinearLayout container = new LinearLayout(ui);
        container.setOrientation(LinearLayout.VERTICAL);
        container.setBackgroundColor(ui.bg);
        container.setFitsSystemWindows(true);

        LinearLayout bar = new LinearLayout(ui);
        bar.setOrientation(LinearLayout.HORIZONTAL);
        bar.setGravity(Gravity.CENTER_VERTICAL);
        bar.setBackgroundColor(ui.surface);
        int p = ui.dp(10);
        bar.setPadding(p, ui.dp(6), p, ui.dp(6));

        boolean[] completed = {false};
        boolean[] handedToExternal = {false};

        FrameLayout close = ui.icon(R.drawable.lucide_x, t("关闭", "Close"), dialog::dismiss);
        bar.addView(close);

        TextView title = ui.label(t("Microsoft 账户登录", "Microsoft sign-in"), 15, ui.ink);
        title.setTypeface(null, android.graphics.Typeface.BOLD);
        LinearLayout.LayoutParams tp = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f);
        tp.leftMargin = ui.dp(8);
        tp.rightMargin = ui.dp(8);
        bar.addView(title, tp);

        TextView external = ui.label(t("浏览器打开", "Browser"), 13, ui.blue);
        external.setPadding(ui.dp(10), ui.dp(6), ui.dp(10), ui.dp(6));
        GradientDrawable pill = new GradientDrawable();
        pill.setColor(ui.raised);
        pill.setCornerRadius(ui.dp(8));
        external.setBackground(pill);
        external.setOnClickListener(v -> {
            handedToExternal[0] = true;
            dialog.dismiss();
            ui.openBrowser(authUrl);
        });
        bar.addView(external);
        container.addView(bar, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ui.dp(48)));

        ProgressBar progress = new ProgressBar(ui, null, android.R.attr.progressBarStyleHorizontal);
        progress.setIndeterminate(true);
        container.addView(progress, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ui.dp(3)));

        WebView webView = new WebView(ui);
        webView.setBackgroundColor(Color.WHITE);
        WebSettings settings = webView.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setDomStorageEnabled(true);
        settings.setJavaScriptCanOpenWindowsAutomatically(true);
        settings.setSupportMultipleWindows(false);
        CookieManager cookies = CookieManager.getInstance();
        cookies.setAcceptCookie(true);
        cookies.setAcceptThirdPartyCookies(webView, true);

        webView.setWebChromeClient(new WebChromeClient() {
            @Override public void onProgressChanged(WebView view, int newProgress) {
                progress.setVisibility(newProgress >= 100 ? View.GONE : View.VISIBLE);
            }
        });

        webView.setWebViewClient(new WebViewClient() {
            @Override public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                return handleUri(request.getUrl());
            }

            @SuppressWarnings("deprecation")
            @Override public boolean shouldOverrideUrlLoading(WebView view, String url) {
                return handleUri(Uri.parse(url));
            }

            private boolean handleUri(Uri uri) {
                if (uri == null) return false;
                String scheme = uri.getScheme();
                String host = uri.getHost();
                if ("http".equals(scheme) && ("localhost".equals(host) || "127.0.0.1".equals(host))) {
                    completed[0] = true;
                    forwardLoopback(uri);
                    dialog.dismiss();
                    return true;
                }
                if (!"https".equals(scheme) && !"http".equals(scheme)) {
                    return true;
                }
                return false;
            }
        });

        container.addView(webView, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f));
        dialog.setContentView(container);
        dialog.setOnDismissListener(d -> {
            webView.stopLoading();
            webView.destroy();
            if (!completed[0] && !handedToExternal[0] && callbackPort > 0) {
                cancelLoopback(callbackPort);
            }
        });
        dialog.show();
        Window window = dialog.getWindow();
        if (window != null) {
            window.setLayout(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT);
            window.setStatusBarColor(ui.bg);
            window.setNavigationBarColor(ui.bg);
            if (Build.VERSION.SDK_INT >= 30) {
                WindowInsetsController controller = window.getInsetsController();
                if (controller != null) {
                    int light = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS | WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
                    controller.setSystemBarsAppearance(ui.dark ? 0 : light, light);
                }
            }
        }
        webView.loadUrl(authUrl);
    }

    private static int extractRedirectPort(String authUrl) {
        try {
            String redirect = Uri.parse(authUrl).getQueryParameter("redirect_uri");
            if (redirect != null) return Uri.parse(redirect).getPort();
        } catch (Exception ignored) { }
        return -1;
    }

    private static void forwardLoopback(Uri uri) {
        WORK.execute(() -> {
            int port = uri.getPort();
            if (port <= 0) return;
            String path = uri.getEncodedPath();
            if (path == null || path.isEmpty()) path = "/";
            String query = uri.getEncodedQuery();
            String target = (query == null || query.isEmpty()) ? path : (path + "?" + query);
            sendLoopbackRequest(port, target);
        });
    }

    private static void cancelLoopback(int port) {
        WORK.execute(() -> sendLoopbackRequest(port, "/?error=access_denied&error_description=cancelled"));
    }

    private static void sendLoopbackRequest(int port, String target) {
        try (Socket socket = new Socket("127.0.0.1", port)) {
            socket.setSoTimeout(5000);
            String req = "GET " + target + " HTTP/1.1\r\nHost: localhost:" + port + "\r\nConnection: close\r\n\r\n";
            socket.getOutputStream().write(req.getBytes(StandardCharsets.UTF_8));
            socket.getOutputStream().flush();
            socket.getInputStream().read();
        } catch (Exception e) {
            Log.w("iMail", "OAuth loopback forward failed: " + e.getMessage());
        }
    }
}
