package dev.honestnotify;

import android.content.Context;
import android.content.SharedPreferences;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.text.SimpleDateFormat;
import java.util.Date;
import java.util.Locale;

/** The notifications that the server does not have yet, and what happened lately. Kept when the phone restarts. */
final class Queue {
    private static final int LINES = 20;

    static synchronized void add(Context context, long posted, String title, String text) {
        JSONArray waiting = read(context, "waiting");
        try {
            JSONObject item = new JSONObject().put("posted", posted).put("title", title).put("text", text);
            for (int i = 0; i < waiting.length(); i++) {
                if (waiting.getJSONObject(i).toString().equals(item.toString())) {
                    return;
                }
            }
            waiting.put(item);
        } catch (JSONException error) {
            throw new IllegalStateException(error);
        }
        write(context, "waiting", waiting);
    }

    /** The oldest one, or null. */
    static synchronized JSONObject first(Context context) {
        return read(context, "waiting").optJSONObject(0);
    }

    static synchronized void removeFirst(Context context) {
        JSONArray waiting = read(context, "waiting");
        waiting.remove(0);
        write(context, "waiting", waiting);
    }

    static synchronized int size(Context context) {
        return read(context, "waiting").length();
    }

    /** The newest line is first. */
    static synchronized void log(Context context, String line) {
        JSONArray old = read(context, "log");
        JSONArray lines = new JSONArray();
        lines.put(new SimpleDateFormat("d MMM HH:mm", Locale.US).format(new Date()) + "  " + line);
        for (int i = 0; i < old.length() && i < LINES - 1; i++) {
            lines.put(old.optString(i));
        }
        write(context, "log", lines);
    }

    static synchronized String lines(Context context) {
        JSONArray lines = read(context, "log");
        StringBuilder all = new StringBuilder();
        for (int i = 0; i < lines.length(); i++) {
            all.append(lines.optString(i)).append('\n');
        }
        return all.toString();
    }

    private static SharedPreferences preferences(Context context) {
        return context.getSharedPreferences("queue", Context.MODE_PRIVATE);
    }

    private static JSONArray read(Context context, String key) {
        try {
            return new JSONArray(preferences(context).getString(key, "[]"));
        } catch (JSONException error) {
            return new JSONArray();
        }
    }

    private static void write(Context context, String key, JSONArray value) {
        preferences(context).edit().putString(key, value.toString()).commit();
    }
}
