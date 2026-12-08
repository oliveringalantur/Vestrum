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
 * {@code window.vestrumAndroid.startDictation/speechState/stopDictation}.
 *
 * Recognition runs through Android's ON-DEVICE SpeechRecognizer only
 * (API 33+: {@code SpeechRecognizer.isOnDeviceRecognitionAvailable} +
 * {@code createOnDeviceSpeechRecognizer}); audio never leaves the app or the
 * device — the app itself opens no network connection for dictation, and the
 * only sockets this app holds are the loopback desk and engine listeners.
 * There is deliberately NO fallback to the network recognizer
 * ({@code createSpeechRecognizer} with {@code EXTRA_PREFER_OFFLINE}): that
 * path can send microphone audio to the vendor's cloud servers, which would
 * violate the hard on-device privacy invariant. Where on-device recognition
 * is unavailable (or the RECORD_AUDIO permission is denied) the bridge fails
 * closed with an explicit error state and the web layer shows the
 * unsupported disclosure; nothing is ever recorded. Recognized words are
 * handed back as text and land in the editable draft; the app never sends
 * them automatically.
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
            return resultJson(false, "permission-pending");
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
            // Device-only recognition, hard requirement: Android 13+ with an
            // available ON-DEVICE recognizer. Never fall back to
            // SpeechRecognizer.createSpeechRecognizer (the network-backed
            // recognizer) — not even with EXTRA_PREFER_OFFLINE, because that
            // path can transmit microphone audio off the device. Fail closed.
            if (Build.VERSION.SDK_INT < 33
                    || !SpeechRecognizer.isOnDeviceRecognitionAvailable(activity)) {
                setState("error", null,
                        "On-device speech recognition needs Android 13+ and is not available on this device; nothing was recorded.");
                return resultJson(false,
                        "on-device recognition unavailable (Android 13+ required); nothing was recorded");
            }
            recognizer = SpeechRecognizer.createOnDeviceSpeechRecognizer(activity);
            Intent intent = new Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH)
                    .putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
                    .putExtra(RecognizerIntent.EXTRA_LANGUAGE, pendingLang)
                    .putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true)
                    .putExtra(RecognizerIntent.EXTRA_MAX_RESULTS, 1);
            // No EXTRA_PREFER_OFFLINE and no network extras: the on-device
            // recognizer never uses the network, so audio never leaves the app.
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
                        // The on-device recognizer never touches the network;
                        // a network error here means the host is not honoring
                        // the device-only path, so it is reported, not retried.
                        case SpeechRecognizer.ERROR_NETWORK, SpeechRecognizer.ERROR_NETWORK_TIMEOUT ->
                                "on-device recognizer reported a network error; no audio was sent by this app";
                        case SpeechRecognizer.ERROR_NO_MATCH -> "no speech recognized";
                        case SpeechRecognizer.ERROR_SPEECH_TIMEOUT -> "no speech heard";
                        default -> "on-device recognizer error " + err;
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
            return resultJson(true, null);
        } catch (Throwable t) {
            setState("error", null, String.valueOf(t.getMessage()));
            return resultJson(false, String.valueOf(t.getMessage()));
        }
    }

    /** {started, error?} envelope; JSONObject.put is checked on Android, so
     * build it defensively exactly like stateJson below. */
    private static String resultJson(boolean started, String error) {
        JSONObject o = new JSONObject();
        try {
            o.put("started", started);
            if (error != null) o.put("error", error);
        } catch (Exception ignored) {}
        return o.toString();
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
