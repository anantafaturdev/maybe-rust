package dev.honestnotify;

import android.app.Activity;
import android.content.ComponentName;
import android.content.Intent;
import android.content.res.ColorStateList;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.RippleDrawable;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup.LayoutParams;
import android.view.accessibility.AccessibilityNodeInfo;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

import java.text.SimpleDateFormat;
import java.util.Date;
import java.util.Locale;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/** Shows whether it works, what to do if not, and what was sent. It looks like the web app. */
public class MainActivity extends Activity {
    private static final int REGULAR = 400;
    private static final int MEDIUM = 500;

    private final Handler handler = new Handler(Looper.getMainLooper());
    private LinearLayout page;
    /** What the page was made from, so that it is only made again when something changed. */
    private String shown;
    private final Runnable refresh = new Runnable() {
        @Override
        public void run() {
            show();
            handler.postDelayed(this, 1000);
        }
    };

    @Override
    protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        page = column();
        page.setPadding(dp(16), dp(20), dp(16), dp(28));
        ScrollView scroll = new ScrollView(this);
        scroll.setFitsSystemWindows(true);
        scroll.addView(page);
        setContentView(scroll);
    }

    @Override
    protected void onResume() {
        super.onResume();
        handler.post(refresh);
    }

    @Override
    protected void onPause() {
        handler.removeCallbacks(refresh);
        super.onPause();
    }

    private void show() {
        boolean isAllowed = isAllowed();
        int waiting = Queue.size(this);
        String lines = Queue.lines(this);
        String today = new SimpleDateFormat("d MMM", Locale.US).format(new Date());
        String now = isAllowed + "|" + waiting + "|" + today + "|" + lines;
        if (now.equals(shown)) {
            return;
        }
        shown = now;
        String[] log = lines.isEmpty() ? new String[0] : lines.split("\n");
        page.removeAllViews();
        add(page, header(), 0);
        add(page, status(isAllowed, waiting, log), 20);
        add(page, text("Activity", 18, R.color.text_primary, MEDIUM), 28);
        activity(log, today);
    }

    private LinearLayout header() {
        LinearLayout header = new LinearLayout(this);
        header.setGravity(Gravity.CENTER_VERTICAL);
        ImageView logo = new ImageView(this);
        logo.setImageResource(R.drawable.logo);
        header.addView(logo, new LinearLayout.LayoutParams(dp(36), dp(36)));
        TextView name = text("Honest Notify", 20, R.color.text_primary, MEDIUM);
        name.setPadding(dp(10), 0, 0, 0);
        header.addView(name);
        return header;
    }

    private LinearLayout status(boolean isAllowed, int waiting, String[] log) {
        LinearLayout card = card();
        card.setPadding(dp(16), dp(16), dp(16), dp(16));
        Line last = log.length > 0 ? new Line(log[0]) : null;
        if (!isAllowed) {
            say(card, R.color.destructive, "Notification access is off", "Turn it on so that new payments can be seen.");
            add(card, button("Turn on access", true,
                    () -> startActivity(new Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS))), 16);
        } else if (waiting > 0) {
            boolean failed = last != null && last.isProblem;
            String count = waiting == 1 ? "1 notification is waiting" : waiting + " notifications are waiting";
            say(card, failed ? R.color.destructive : R.color.text_secondary, failed ? "Could not send" : "Sending",
                    failed ? last.title + ". " + count + " and will be tried again." : count + ".");
            add(card, button("Try again now", true, () -> SendJob.schedule(this, true)), 16);
        } else {
            say(card, R.color.success, "Ready", "New Honest payments are added to your finance app.");
            add(card, button("Send a test", false, () -> {
                Queue.add(this, System.currentTimeMillis(), "Test", "Test from the phone");
                SendJob.schedule(this, true);
            }), 16);
        }
        return card;
    }

    /** A colored dot with a title, and what it means. */
    private void say(LinearLayout card, int color, String title, String more) {
        LinearLayout row = new LinearLayout(this);
        row.setGravity(Gravity.CENTER_VERTICAL);
        View dot = new View(this);
        dot.setBackground(shape(color, 4));
        row.addView(dot, new LinearLayout.LayoutParams(dp(8), dp(8)));
        TextView words = text(title, 18, R.color.text_primary, MEDIUM);
        words.setPadding(dp(8), 0, 0, 0);
        row.addView(words);
        add(card, row, 0);
        add(card, text(more, 14, R.color.text_secondary, REGULAR), 4);
    }

    /** A card for each day, as in the list of transactions. */
    private void activity(String[] log, String today) {
        if (log.length == 0) {
            LinearLayout card = card();
            card.setPadding(dp(16), dp(16), dp(16), dp(16));
            add(card, text("Nothing was sent yet", 14, R.color.text_secondary, REGULAR), 0);
            add(page, card, 12);
            return;
        }
        LinearLayout card = null;
        String day = null;
        for (int i = 0; i < log.length; i++) {
            Line line = new Line(log[i]);
            // The same problem many times in a row is one line, with the newest time.
            int times = 1;
            while (line.isProblem && i + 1 < log.length && line.isSame(new Line(log[i + 1]))) {
                times++;
                i++;
            }
            if (!line.day.equals(day)) {
                day = line.day;
                TextView title = text(day.equals(today) ? "Today" : day, 12, R.color.text_secondary, MEDIUM);
                title.setPadding(dp(4), 0, 0, 0);
                add(page, title, card == null ? 12 : 20);
                card = card();
                add(page, card, 8);
            } else {
                View divider = new View(this);
                divider.setBackgroundColor(getColor(R.color.border));
                card.addView(divider, new LinearLayout.LayoutParams(LayoutParams.MATCH_PARENT, dp(1)));
            }
            add(card, row(line, times), 0);
        }
    }

    private LinearLayout row(Line line, int times) {
        LinearLayout row = new LinearLayout(this);
        row.setGravity(Gravity.CENTER_VERTICAL);
        row.setPadding(dp(14), dp(10), dp(14), dp(10));
        LinearLayout words = column();
        add(words, text(line.title, 14, line.isProblem ? R.color.destructive : R.color.text_primary, MEDIUM), 0);
        String detail = line.detail.isEmpty() ? line.time : line.detail + " • " + line.time;
        add(words, text(times > 1 ? detail + " • " + times + " times" : detail, 12, R.color.text_secondary, REGULAR), 4);
        row.addView(words, new LinearLayout.LayoutParams(0, LayoutParams.WRAP_CONTENT, 1));
        if (!line.amount.isEmpty()) {
            TextView amount = text(line.amount, 14, R.color.text_primary, MEDIUM);
            amount.setPadding(dp(12), 0, 0, 0);
            row.addView(amount);
        }
        return row;
    }

    /** A line of the log, in words for people. */
    private static final class Line {
        private static final Pattern PAYMENT = Pattern.compile("✅\\s*(.+) Transaksi (Rp[0-9.]+) sukses\\.");

        final String day;
        final String time;
        final String title;
        final String detail;
        /** Empty if it is not about a payment. */
        final String amount;
        final boolean isProblem;

        Line(String line) {
            String[] parts = line.split("  ", 2);
            int space = parts[0].lastIndexOf(' ');
            day = space < 0 ? "" : parts[0].substring(0, space);
            time = parts[0].substring(space + 1);
            String rest = parts.length > 1 ? parts[1] : "";
            int colon = rest.indexOf(": ");
            String outcome = outcome(colon < 0 ? "" : rest.substring(0, colon));
            isProblem = outcome == null;
            if (isProblem) {
                String problem = rest.replace(", will retry", "");
                title = problem.isEmpty() ? "" : problem.substring(0, 1).toUpperCase(Locale.US) + problem.substring(1);
                detail = "";
                amount = "";
                return;
            }
            String about = rest.substring(colon + 2);
            boolean isTest = about.equals("Test Test from the phone");
            Matcher payment = PAYMENT.matcher(about);
            boolean isPayment = payment.matches();
            title = isTest ? "Test" : isPayment ? payment.group(1) : about;
            detail = isTest ? "Your server answered" : outcome;
            amount = isPayment ? payment.group(2) : "";
        }

        boolean isSame(Line other) {
            return title.equals(other.title) && day.equals(other.day);
        }

        private static String outcome(String word) {
            switch (word) {
                case "added": return "Added";
                case "matched": return "Was recorded already";
                case "known": return "Was sent already";
                case "held": return "Not added";
                case "refused and dropped": return "Refused by the server";
                default: return null;
            }
        }
    }

    private boolean isAllowed() {
        String allowed = Settings.Secure.getString(getContentResolver(), "enabled_notification_listeners");
        return allowed != null && allowed.contains(new ComponentName(this, Listener.class).flattenToString());
    }

    private LinearLayout column() {
        LinearLayout column = new LinearLayout(this);
        column.setOrientation(LinearLayout.VERTICAL);
        return column;
    }

    private LinearLayout card() {
        LinearLayout card = column();
        GradientDrawable back = shape(R.color.container, 12);
        back.setStroke(dp(1), getColor(R.color.border));
        card.setBackground(back);
        return card;
    }

    private TextView text(String words, int size, int color, int weight) {
        TextView view = new TextView(this);
        view.setText(words);
        view.setTextSize(size);
        view.setTextColor(getColor(color));
        view.setTypeface(getResources().getFont(R.font.geist));
        view.setFontVariationSettings("'wght' " + weight);
        return view;
    }

    private TextView button(String label, boolean isMain, Runnable action) {
        TextView button = text(label, 14, isMain ? R.color.text_inverse : R.color.text_primary, MEDIUM);
        button.setGravity(Gravity.CENTER);
        button.setMinHeight(dp(44));
        GradientDrawable back = shape(isMain ? R.color.button_primary : R.color.button_secondary, 8);
        button.setBackground(new RippleDrawable(ColorStateList.valueOf(0x33888888), back, null));
        button.setAccessibilityDelegate(new View.AccessibilityDelegate() {
            @Override
            public void onInitializeAccessibilityNodeInfo(View view, AccessibilityNodeInfo info) {
                super.onInitializeAccessibilityNodeInfo(view, info);
                info.setClassName("android.widget.Button");
            }
        });
        button.setOnClickListener(view -> action.run());
        return button;
    }

    private GradientDrawable shape(int color, int radius) {
        GradientDrawable shape = new GradientDrawable();
        shape.setColor(getColor(color));
        shape.setCornerRadius(dp(radius));
        return shape;
    }

    private void add(LinearLayout parent, View child, int above) {
        LinearLayout.LayoutParams place =
                new LinearLayout.LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT);
        place.topMargin = dp(above);
        parent.addView(child, place);
    }

    private int dp(int size) {
        return Math.round(size * getResources().getDisplayMetrics().density);
    }
}
