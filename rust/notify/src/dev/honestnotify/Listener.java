package dev.honestnotify;

import android.app.Notification;
import android.content.ComponentName;
import android.service.notification.NotificationListenerService;
import android.service.notification.StatusBarNotification;

/** Android calls this for every notification. Only those of the Honest app are looked at. */
public class Listener extends NotificationListenerService {
    private static final String HONEST = "com.honestbank.android";

    @Override
    public void onNotificationPosted(StatusBarNotification posted) {
        take(posted);
    }

    /** What is showing already, such as after a restart of the phone. The server ignores what it has. */
    @Override
    public void onListenerConnected() {
        StatusBarNotification[] showing = getActiveNotifications();
        if (showing != null) {
            for (StatusBarNotification one : showing) {
                take(one);
            }
        }
    }

    @Override
    public void onListenerDisconnected() {
        requestRebind(new ComponentName(this, Listener.class));
    }

    private void take(StatusBarNotification posted) {
        if (!HONEST.equals(posted.getPackageName())) {
            return;
        }
        Notification notification = posted.getNotification();
        if ((notification.flags & Notification.FLAG_GROUP_SUMMARY) != 0) {
            return;
        }
        String title = text(notification, Notification.EXTRA_TITLE);
        String text = text(notification, Notification.EXTRA_TEXT);
        if (title.isEmpty() && text.isEmpty()) {
            return;
        }
        // "when" stays the same if the app shows the notification again.
        long time = notification.when > 0 ? notification.when : posted.getPostTime();
        Queue.add(this, time, title, text);
        SendJob.schedule(this, false);
    }

    private static String text(Notification notification, String key) {
        CharSequence value = notification.extras.getCharSequence(key);
        return value == null ? "" : value.toString();
    }
}
