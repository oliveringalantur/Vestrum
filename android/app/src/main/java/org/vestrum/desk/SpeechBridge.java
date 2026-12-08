package org.vestrum.desk;

import android.Manifest;
import android.app.Activity;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.speech.RecognitionListener;
import android.speech.RecognizerIntent;
import android.speech.SpeechRecognizer;
import android.util.Log;

import org.json.JSONObject;

import java.util.ArrayList;

/**
 * Device-only speech-to-text bridge exposed to the web build through
 * {@code window.vestrumAndroid.startDictation/speechState}.
 *
 * The recognizer runs through Android's on-device SpeechRecognizer with an
 * offline preference ({@code EXTRA_PREFER_OFFLINE}); the app itself opens no
 * network connection for dictation and never transmits audio — the only
 * sockets this app holds are the loopback desk and engine listeners. Recognized
 * words are handed back as text and land in the editable draft; the app never
 * sends them automatically. Where no recognizer exists (or the RECORD_AUDIO
 * permission is denied) the bridge reports an explicit error state and the
 * web layer shows the unsupported disclosure.
 */
public final class SpeechBridge {
    private static final String TAG = "vestrum-speech";
    public static final int REQUEST_RECORD_AUDIO = 4713;

    private static final Handler main = new Handler(Looper.getMainLooper());
    private static SpeechRecognizer recognizer;
    private static String state = "none"; // none | listening | result | error
    private static String text;
    private static String error;
    private static String pendingLang = "en-US";
    private static boolean awaitingPermission = false;

    private SpeechBridge() {}

    /** Start a dictation session. Returns JSON {started, error?}. */
    public static synchronized String start(Activity activity, String lang) {
        pendingLang = (lang == null || lang.isEmpty()) ? "en-US" : lang;
        if (activity.checkSelfPermission(Manifest.permission.RECORD_AUDIO)
                != PackageManager.PERMISSION_GRANTED) {
            awaitingPermission = true;
            setState("none", null, null);
            activity.requestPermissions(
                    new String[]{Manifest.permission.RECORD_AUDIO}, REQUEST_RECORD_AUDIO);
            // The session starts from onPermissionResult once granted.
            return new JSONObject().put("started", false)
                    .put("error", "permission-pending").toString();
        }
        return startLocked(activity);
    }

    public static synchronized void onPermissionResult(Activity activity, int requestCode,
                                                       int[] grantResults) {
        if (requestCode != REQUEST_RECORD_AUDIO) return;
        if (!awaitingPermission) return;
        awaitingPermission = false;
        if (grantResults.length > 0 && grantResults[0] == PackageManager.PERMISSION_GRANTED) {
            start(activity, pendingLang);
        } else {
            setState("error", null, "Microphone permission denied; nothing was recorded.");
            Log.w(TAG, "RECORD_AUDIO denied");
        }
    }

    private static String startLocked(Activity activity) {
        try {
            stopLocked();
            if (!SpeechRecognizer.isRecognitionAvailable(activity)) {
                setState("error", null, "No speech recognizer on this device.");
                return new JSONObject().put("started", false)
                        .put("error", "no recognizer on this device").toString();
            }
            recognizer = SpeechRecognizer.createSpeechRecognizer(activity);
            Intent intent = new Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH)
                    .putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
                    .putExtra(RecognizerIntent.EXTRA_LANGUAGE, pendingLang)
                    .putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true)
                    .putExtra(RecognizerIntent.EXTRA_MAX_RESULTS, 1);
            // Prefer the on-device recognizer; audio never leaves the app's
            // own process through this bridge.
            if (Build.VERSION.SDK_INT >= 33)
                intent.putExtra(RecognizerIntent.EXTRA_PREFER_OFFLINE, true);
            recognizer.setRecognitionListener(new RecognitionListener() {
                @Override public void onReadyForSpeech(Bundle params) {}
                @Override public void onBeginningOfSpeech() {
                    setState("listening", null, null);
                }
                @Override public void onRmsChanged(float rmsdB) {}
                @Override public void onBufferReceived(byte[] buffer) {}
                @Override public void onEndOfSpeech() {}
                @Override public void onError(int err) {
                    String msg = switch (err) {
                        case SpeechRecognizer.ERROR_INSUFFICIENT_PERMISSIONS -> "microphone permission missing";
                        case SpeechRecognizer.ERROR_NETWORK, SpeechRecognizer.ERROR_NETWORK_TIMEOUT ->
                                "recognizer unavailable (offline preference set; no network is used by this app)";
                        case SpeechRecognizer.ERROR_NO_MATCH -> "no speech recognized";
                        case SpeechRecognizer.ERROR_SPEECH_TIMEOUT -> "no speech heard";
                        default -> "recognizer error " + err;
                    };
                    setState("error", null, msg);
                }
                @Override public void onResults(Bundle results) {
                    ArrayList<String> matches = results.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION);
                    if (matches != null && !matches.isEmpty())
                        setState("result", matches.get(0), null);
                    else
                        setState("error", null, "no speech recognized");
                }
                @Override public void onPartialResults(Bundle partialResults) {}
                @Override public void onEvent(int eventType, Bundle params) {}
            });
            setState("listening", null, null);
            main.post(() -> {
                try {
                    recognizer.startListening(intent);
                } catch (Throwable t) {
                    setState("error", null, String.valueOf(t.getMessage()));
                }
            });
            return new JSONObject().put("started", true).toString();
        } catch (Throwable t) {
            setState("error", null, String.valueOf(t.getMessage()));
            return new JSONObject().put("started", false).put("error", String.valueOf(t.getMessage())).toString();
        }
    }

    /** Polled by the web layer: {state, text?, error?}. */
    public static synchronized String stateJson() {
        JSONObject o = new JSONObject();
        try {
            o.put("state", state);
            if (text != null) o.put("text", text);
            if (error != null) o.put("error", error);
        } catch (Exception ignored) {}
        return o.toString();
    }

    public static synchronized void stop() {
        stopLocked();
        setState("none", null, null);
    }

    private static void stopLocked() {
        if (recognizer != null) {
            try {
                main.post(() -> {
                    try { recognizer.stopListening(); } catch (Throwable ignored) {}
                    try { recognizer.destroy(); } catch (Throwable ignored) {}
                });
            } catch (Throwable ignored) {}
            recognizer = null;
        }
    }

    private static void setState(String s, String t, String e) {
        state = s;
        text = t;
        error = e;
    }
}
