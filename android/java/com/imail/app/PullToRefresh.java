package com.imail.app;

import android.animation.ObjectAnimator;
import android.animation.ValueAnimator;
import android.os.SystemClock;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewConfiguration;
import android.view.animation.DecelerateInterpolator;
import android.view.animation.LinearInterpolator;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.ListView;

final class PullToRefresh extends FrameLayout {
    private static final long MIN_SPIN_MS = 320;

    final FrameLayout content;
    private final MainActivity activity;
    private final ListView list;
    private final ImageView indicator;
    private final int touchSlop, indicatorSize, threshold, maxPull, resistance;
    private final int restingColor, readyColor;
    private float downX, downY, distance;
    private boolean tracking, dragging, refreshing;
    private long refreshStarted;
    private ValueAnimator settle;
    private ObjectAnimator spin;
    private final Runnable hideIndicator = this::hideIndicator;

    PullToRefresh(MainActivity activity, ListView list) {
        super(activity);
        this.activity = activity;
        this.list = list;
        touchSlop = ViewConfiguration.get(activity).getScaledTouchSlop();
        threshold = activity.dp(64);
        maxPull = activity.dp(128);
        resistance = activity.dp(90);
        indicatorSize = activity.dp(36);
        restingColor = activity.muted;
        readyColor = activity.blue;

        content = new FrameLayout(activity);
        addView(content, new LayoutParams(-1, -1));
        indicator = activity.glyph(R.drawable.lucide_refresh_cw, 18, restingColor);
        indicator.setBackground(activity.round(activity.surface, 18));
        activity.pad(indicator, 9, 9, 9, 9);
        if (!Engine.settings().optBoolean("low_performance_mode")) indicator.setElevation(activity.dp(2));
        LayoutParams params = new LayoutParams(indicatorSize, indicatorSize, Gravity.TOP | Gravity.CENTER_HORIZONTAL);
        params.topMargin = -indicatorSize;
        addView(indicator, params);
        showPull(0);
    }

    @Override public boolean onInterceptTouchEvent(MotionEvent event) {
        switch (event.getActionMasked()) {
            case MotionEvent.ACTION_DOWN:
                dragging = false;
                tracking = !refreshing && !activity.syncActive && !list.canScrollVertically(-1);
                downX = event.getX();
                downY = event.getY();
                break;
            case MotionEvent.ACTION_MOVE:
                trackPull(event);
                return dragging;
            case MotionEvent.ACTION_POINTER_DOWN:
            case MotionEvent.ACTION_UP:
            case MotionEvent.ACTION_CANCEL:
                tracking = false;
                break;
        }
        return false;
    }

    @Override public boolean onTouchEvent(MotionEvent event) {
        switch (event.getActionMasked()) {
            case MotionEvent.ACTION_DOWN:
                return tracking;
            case MotionEvent.ACTION_MOVE:
                trackPull(event);
                break;
            case MotionEvent.ACTION_POINTER_DOWN:
            case MotionEvent.ACTION_CANCEL:
                finishDrag(false);
                break;
            case MotionEvent.ACTION_UP:
                if (dragging) trackPull(event);
                finishDrag(distance >= threshold);
                break;
        }
        return true;
    }

    private void trackPull(MotionEvent event) {
        if (!tracking) return;
        float dy = event.getY() - downY;
        if (!dragging) {
            float dx = Math.abs(event.getX() - downX);
            if (dy < -touchSlop || (dx > touchSlop && dx >= dy)
                || activity.syncActive || list.canScrollVertically(-1)) {
                tracking = false;
                return;
            }
            if (dy <= touchSlop) return;
            dragging = true;
            if (settle != null) settle.cancel();
        }
        float pull = Math.max(0, dy - touchSlop);
        showPull(maxPull * pull / (pull + resistance));
    }

    private void finishDrag(boolean releasedPastThreshold) {
        tracking = false;
        if (!dragging) return;
        dragging = false;
        if (releasedPastThreshold && !activity.syncActive) {
            refreshing = true;
            refreshStarted = SystemClock.uptimeMillis();
            animatePull(threshold);
            float angle = indicator.getRotation();
            spin = ObjectAnimator.ofFloat(indicator, View.ROTATION, angle, angle + 360f);
            spin.setDuration(720);
            spin.setInterpolator(new LinearInterpolator());
            spin.setRepeatCount(ValueAnimator.INFINITE);
            spin.start();
            activity.syncNow();
        } else {
            animatePull(0);
        }
    }

    void finishRefresh() {
        if (!refreshing) return;
        long remaining = MIN_SPIN_MS - (SystemClock.uptimeMillis() - refreshStarted);
        if (remaining > 0) postDelayed(hideIndicator, remaining);
        else hideIndicator();
    }

    private void hideIndicator() {
        refreshing = false;
        spin.cancel();
        spin = null;
        animatePull(0);
    }

    private void animatePull(float target) {
        if (settle != null) settle.cancel();
        settle = ValueAnimator.ofFloat(distance, target);
        settle.setDuration(220);
        settle.setInterpolator(new DecelerateInterpolator());
        settle.addUpdateListener(animation -> showPull((float) animation.getAnimatedValue()));
        settle.start();
    }

    private void showPull(float pull) {
        distance = pull;
        content.setTranslationY(pull);
        indicator.setVisibility(pull > 0 ? VISIBLE : INVISIBLE);
        indicator.setTranslationY((pull + indicatorSize) / 2f);
        indicator.setAlpha(Math.min(1f, pull / threshold));
        indicator.setColorFilter(refreshing || pull >= threshold ? readyColor : restingColor);
        if (!refreshing) indicator.setRotation(270f * Math.min(1f, pull / threshold));
    }

    @Override protected void onDetachedFromWindow() {
        removeCallbacks(hideIndicator);
        if (settle != null) settle.cancel();
        if (spin != null) spin.cancel();
        super.onDetachedFromWindow();
    }
}
