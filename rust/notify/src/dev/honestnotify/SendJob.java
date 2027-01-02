package dev.honestnotify;

import android.app.job.JobInfo;
import android.app.job.JobParameters;
import android.app.job.JobScheduler;
import android.app.job.JobService;
import android.content.ComponentName;
import android.content.Context;

import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.net.URLEncoder;
import java.nio.charset.StandardCharsets;

/** Sends what waits, when there is a network. Android runs it again later if that does not work. */
public class SendJob extends JobService {
    private static final int ID = 1;
    private static final Object ONE_AT_A_TIME = new Object();

    /** With `now` it does not wait for the next try after a failure. */
    static void schedule(Context context, boolean now) {
        JobScheduler scheduler = context.getSystemService(JobScheduler.class);
        if (!now && scheduler.getPendingJob(ID) != null) {
            return;
        }
        scheduler.schedule(new JobInfo.Builder(ID, new ComponentName(context, SendJob.class))
                .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY)
                .setBackoffCriteria(30_000, JobInfo.BACKOFF_POLICY_EXPONENTIAL)
                .setPersisted(true)
                .build());
    }

    @Override
    public boolean onStartJob(JobParameters parameters) {
        new Thread(() -> {
            synchronized (ONE_AT_A_TIME) {
                boolean sent = true;
                JSONObject item;
                while (sent && (item = Queue.first(this)) != null) {
                    sent = send(item);
                }
                jobFinished(parameters, !sent);
            }
        }).start();
        return true;
    }

    @Override
    public boolean onStopJob(JobParameters parameters) {
        return true;
    }

    /** False to try again later. */
    private boolean send(JSONObject item) {
        String title = item.optString("title");
        String about = title + " " + item.optString("text");
        try {
            String form = "posted=" + item.optLong("posted")
                    + "&title=" + encode(title)
                    + "&text=" + encode(item.optString("text"));
            HttpURLConnection connection = (HttpURLConnection) new URL(Config.URL).openConnection();
            try {
                connection.setConnectTimeout(20_000);
                connection.setReadTimeout(20_000);
                connection.setInstanceFollowRedirects(false);
                connection.setRequestMethod("POST");
                connection.setRequestProperty("Authorization", "Bearer " + Config.TOKEN);
                connection.setRequestProperty("Content-Type", "application/x-www-form-urlencoded");
                connection.setRequestProperty("User-Agent", "HonestNotify/1");
                connection.setDoOutput(true);
                try (OutputStream body = connection.getOutputStream()) {
                    body.write(form.getBytes(StandardCharsets.UTF_8));
                }
                int status = connection.getResponseCode();
                if (status == 200) {
                    String answer;
                    try (BufferedReader reader = new BufferedReader(
                            new InputStreamReader(connection.getInputStream(), StandardCharsets.UTF_8))) {
                        answer = String.valueOf(reader.readLine());
                    }
                    // Only the app says these words. Anything else, such as a sign-in page of a Wi-Fi, is no answer.
                    if (answer.matches("added|matched|held|known")) {
                        Queue.removeFirst(this);
                        Queue.log(this, answer + ": " + about);
                        return true;
                    }
                }
                if (status == 400) {
                    Queue.removeFirst(this);
                    Queue.log(this, "refused and dropped: " + about);
                    return true;
                }
                boolean challenged = connection.getHeaderField("cf-mitigated") != null;
                String location = String.valueOf(connection.getHeaderField("Location"));
                String problem = challenged ? "blocked by Cloudflare"
                        : location.contains("cloudflareaccess.com") ? "stopped by the Cloudflare login"
                        : "server said " + status;
                Queue.log(this, problem + ", will retry");
                return false;
            } finally {
                connection.disconnect();
            }
        } catch (IOException error) {
            Queue.log(this, "no connection, will retry");
            return false;
        }
    }

    private static String encode(String value) throws IOException {
        return URLEncoder.encode(value, "UTF-8");
    }
}
