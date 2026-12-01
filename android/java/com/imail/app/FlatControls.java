package com.imail.app;

import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.RectF;
import android.os.Build;
import android.os.Bundle;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewConfiguration;
import android.view.accessibility.AccessibilityNodeInfo;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ScrollView;

final class FlatControls {
    private FlatControls() {}

    static final class Switch extends View {
        private final MainActivity ui;
        private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final RectF track = new RectF();
        private boolean checked;

        Switch(MainActivity ui, String name, boolean checked) {
            super(ui);
            this.ui = ui;
            this.checked = checked;
            setContentDescription(name);
            setFocusable(true);
            setClickable(true);
        }

        boolean isChecked() { return checked; }

        void setChecked(boolean value) {
            if (value == checked) return;
            checked = value;
            invalidate();
        }

        @Override protected void onDraw(Canvas canvas) {
            float width = ui.dp(38), height = ui.dp(22), knob = ui.dp(8);
            float x = getWidth() - width, y = (getHeight() - height) / 2f;
            track.set(x, y, x + width, y + height);
            paint.setColor(checked ? ui.accent : ui.selected);
            canvas.drawRoundRect(track, height / 2, height / 2, paint);
            paint.setColor(Color.WHITE);
            float inset = ui.dp(3) + knob;
            canvas.drawCircle(checked ? x + width - inset : x + inset, y + height / 2, knob, paint);
        }

        @Override public void onInitializeAccessibilityNodeInfo(AccessibilityNodeInfo info) {
            super.onInitializeAccessibilityNodeInfo(info);
            info.setClassName("android.widget.Switch");
            info.setCheckable(true);
            info.setChecked(checked);
        }
    }

    static final class Overlay {
        private final MainActivity ui;
        private final FrameLayout frame;
        private final LinearLayout content;
        private final View anchor;
        private final FrameLayout backdrop;
        private final ScrollView panel;

        Overlay(MainActivity ui, LinearLayout content, View anchor) {
            this.ui = ui;
            this.frame = ui.frame;
            this.content = content;
            this.anchor = anchor;
            backdrop = new FrameLayout(ui);
            backdrop.setBackgroundColor(anchor == null ? ui.scrim : Color.TRANSPARENT);
            backdrop.setOnClickListener(v -> dismiss());
            backdrop.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            panel = new ScrollView(ui) {
                @Override protected void onMeasure(int widthSpec, int heightSpec) {
                    int available = Math.max(ui.dp(92), frame.getHeight()
                        - frame.getPaddingTop() - frame.getPaddingBottom());
                    int limit = Math.min(MeasureSpec.getSize(heightSpec), Math.round(available * .82f));
                    super.onMeasure(widthSpec, MeasureSpec.makeMeasureSpec(limit, MeasureSpec.AT_MOST));
                }
            };
            panel.setBackground(ui.round(ui.surface, anchor == null ? 12 : 8));
            panel.setClipToOutline(true);
            panel.setClickable(true);
            panel.setVerticalScrollBarEnabled(false);
            panel.setOverScrollMode(View.OVER_SCROLL_NEVER);
            panel.setElevation(ui.dp(anchor == null ? 12 : 7));
            panel.addView(content, new ScrollView.LayoutParams(-1, -2));
        }

        void show() {
            if (ui.isDestroyed() || frame != ui.frame || isShowing()) return;
            if (ui.overlay != null) ui.overlay.dismiss();
            ui.hideKeyboard();
            ui.overlay = this;
            ui.root.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS);
            frame.addView(backdrop, new FrameLayout.LayoutParams(-1, -1));
            int w = frame.getWidth() - frame.getPaddingLeft() - frame.getPaddingRight();
            int h = frame.getHeight() - frame.getPaddingTop() - frame.getPaddingBottom();
            if (w <= 0) w = ui.getResources().getDisplayMetrics().widthPixels;
            if (h <= 0) h = ui.getResources().getDisplayMetrics().heightPixels;
            int margin = ui.dp(12);
            int panelWidth = Math.min(Math.max(ui.dp(120), w - margin * 2), ui.dp(anchor == null ? 410 : 216));
            FrameLayout.LayoutParams p = new FrameLayout.LayoutParams(panelWidth, -2, Gravity.CENTER);
            if (anchor != null) {
                int[] a = new int[2], b = new int[2];
                anchor.getLocationOnScreen(a);
                frame.getLocationOnScreen(b);
                int x = a[0] - b[0] - frame.getPaddingLeft();
                int y = a[1] - b[1] - frame.getPaddingTop();
                panel.measure(View.MeasureSpec.makeMeasureSpec(panelWidth, View.MeasureSpec.EXACTLY),
                    View.MeasureSpec.makeMeasureSpec(h, View.MeasureSpec.AT_MOST));
                int height = panel.getMeasuredHeight();
                int below = y + anchor.getHeight() + ui.dp(4);
                int top = below + height <= h - margin ? below : y - height - ui.dp(4);
                p.gravity = Gravity.TOP | Gravity.LEFT;
                p.leftMargin = Math.max(margin, Math.min(w - panelWidth - margin, x + anchor.getWidth() - panelWidth));
                p.topMargin = Math.max(margin, Math.min(h - height - margin, top));
            }
            backdrop.addView(panel, p);
            content.sendAccessibilityEvent(android.view.accessibility.AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED);
        }

        boolean isShowing() { return backdrop.getParent() != null; }

        void dismiss() {
            if (backdrop.getParent() == frame) frame.removeView(backdrop);
            if (ui.overlay == this) {
                ui.overlay = null;
                ui.root.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_AUTO);
            }
        }
    }
}
