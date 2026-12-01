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

    interface VolumeChange { void change(int percent, boolean finished); }

    static final class Slider extends View {
        private final MainActivity ui;
        private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final RectF track = new RectF();
        private final VolumeChange listener;
        private int percent;
        private float downX, downY;
        private boolean dragging;

        Slider(MainActivity ui, String name, int percent, VolumeChange listener) {
            super(ui);
            this.ui = ui;
            this.percent = Math.max(0, Math.min(100, percent));
            this.listener = listener;
            setContentDescription(name);
            setFocusable(true);
            setClickable(true);
        }

        private float start() { return ui.dp(12); }
        private float end() { return Math.max(start() + 1, getWidth() - ui.dp(12)); }

        @Override protected void onDraw(Canvas canvas) {
            float y = getHeight() / 2f, knob = start() + (end() - start()) * percent / 100f;
            float half = ui.dp(2);
            track.set(start(), y - half, end(), y + half);
            paint.setColor(ui.selected);
            canvas.drawRoundRect(track, half, half, paint);
            track.right = knob;
            paint.setColor(ui.accent);
            canvas.drawRoundRect(track, half, half, paint);
            canvas.drawCircle(knob, y, ui.dp(5), paint);
        }

        @Override public boolean onTouchEvent(MotionEvent event) {
            switch (event.getActionMasked()) {
                case MotionEvent.ACTION_DOWN:
                    downX = event.getX();
                    downY = event.getY();
                    return true;
                case MotionEvent.ACTION_MOVE:
                    if (!dragging) {
                        float dx = Math.abs(event.getX() - downX), dy = Math.abs(event.getY() - downY);
                        if (dx < ViewConfiguration.get(ui).getScaledTouchSlop() || dx <= dy) return true;
                        dragging = true;
                        getParent().requestDisallowInterceptTouchEvent(true);
                    }
                    setFromTouch(event.getX(), false);
                    return true;
                case MotionEvent.ACTION_UP:
                    setFromTouch(event.getX(), true);
                    dragging = false;
                    getParent().requestDisallowInterceptTouchEvent(false);
                    performClick();
                    return true;
                case MotionEvent.ACTION_CANCEL:
                    if (dragging) listener.change(percent, true);
                    dragging = false;
                    getParent().requestDisallowInterceptTouchEvent(false);
                    return true;
                default:
                    return super.onTouchEvent(event);
            }
        }

        @Override public boolean performClick() { return super.performClick(); }

        private void setFromTouch(float x, boolean finished) {
            setPercent(Math.round(100 * (x - start()) / (end() - start())), finished);
        }

        private void setPercent(int value, boolean finished) {
            percent = Math.max(0, Math.min(100, value));
            invalidate();
            listener.change(percent, finished);
        }

        @Override public boolean onKeyDown(int keyCode, KeyEvent event) {
            if (keyCode == KeyEvent.KEYCODE_DPAD_LEFT || keyCode == KeyEvent.KEYCODE_DPAD_RIGHT) {
                setPercent(percent + (keyCode == KeyEvent.KEYCODE_DPAD_RIGHT ? 5 : -5), true);
                return true;
            }
            return super.onKeyDown(keyCode, event);
        }

        @Override public void onInitializeAccessibilityNodeInfo(AccessibilityNodeInfo info) {
            super.onInitializeAccessibilityNodeInfo(info);
            info.setClassName("android.widget.SeekBar");
            info.setRangeInfo(AccessibilityNodeInfo.RangeInfo.obtain(AccessibilityNodeInfo.RangeInfo.RANGE_TYPE_INT, 0, 100, percent));
            info.addAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_SCROLL_FORWARD);
            info.addAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_SCROLL_BACKWARD);
            if (Build.VERSION.SDK_INT >= 24) info.addAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_SET_PROGRESS);
        }

        @Override public boolean performAccessibilityAction(int action, Bundle args) {
            if (action == AccessibilityNodeInfo.ACTION_SCROLL_FORWARD || action == AccessibilityNodeInfo.ACTION_SCROLL_BACKWARD) {
                setPercent(percent + (action == AccessibilityNodeInfo.ACTION_SCROLL_FORWARD ? 5 : -5), true);
                return true;
            }
            if (Build.VERSION.SDK_INT >= 24 && action == AccessibilityNodeInfo.AccessibilityAction.ACTION_SET_PROGRESS.getId() && args != null) {
                setPercent((int) args.getFloat(AccessibilityNodeInfo.ACTION_ARGUMENT_PROGRESS_VALUE), true);
                return true;
            }
            return super.performAccessibilityAction(action, args);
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
