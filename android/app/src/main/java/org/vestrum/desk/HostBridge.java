package org.vestrum.desk;

import android.app.Activity;
import android.content.ContentValues;
import android.content.Context;
import android.net.Uri;
import android.os.Build;
import android.os.Environment;
import android.provider.MediaStore;
import android.util.Base64;
import android.util.Log;
import android.webkit.JavascriptInterface;

import java.io.File;
import java.io.FileOutputStream;
import java.io.OutputStream;

import org.vestrum.desk.engine.EngineHost;
import org.vestrum.desk.store.VaultRuntime;

/**
 * Narrow native host surface exposed to the web build as
 * {@code window.vestrumAndroid}. The web app keeps its browser path whenever
 * the object is absent (see src/envelope.ts and src/nativeHost.ts).
 *
 * Capabilities:
 * - saveBytes: exported vault bytes to the shared Downloads collection
 *   (a WebView cannot follow a blob: download URL).
 * - engineState / listModels / selectModel / pickModelFolder / engineIdentity:
 *   the on-device LiteRT-LM engine (model picker + provenance-verified load).
 *   No page content ever leaves the device through here; the engine endpoint
 *   itself is loopback-only (EngineServer).
 */
public final class HostBridge {
    private static final String TAG = "vestrum-bridge";
    private final Context context;
    private final Activity activity;

    public HostBridge(Activity activity) {
        this.activity = activity;
        this.context = activity.getApplicationContext();
    }

    @JavascriptInterface
    public void saveBytes(String base64, String name, String mime) {
        byte[] data;
        try {
            data = Base64.decode(base64, Base64.DEFAULT);
        } catch (IllegalArgumentException e) {
            Log.e(TAG, "saveBytes: bad base64", e);
            return;
        }
        String safeName = name.replaceAll("[^A-Za-z0-9._-]", "_");
        try {
            if (Build.VERSION.SDK_INT >= 29) {
                ContentValues values = new ContentValues();
                values.put(MediaStore.Downloads.DISPLAY_NAME, safeName);
                values.put(MediaStore.Downloads.MIME_TYPE,
                        mime == null || mime.isEmpty() ? "application/octet-stream" : mime);
                values.put(MediaStore.Downloads.RELATIVE_PATH, Environment.DIRECTORY_DOWNLOADS);
                values.put(MediaStore.Downloads.IS_PENDING, 1);
                Uri uri = context.getContentResolver()
                        .insert(MediaStore.Downloads.getContentUri(MediaStore.VOLUME_EXTERNAL), values);
                if (uri == null) throw new IllegalStateException("MediaStore insert failed");
                try (OutputStream out = context.getContentResolver().openOutputStream(uri)) {
                    out.write(data);
                }
                values.clear();
                values.put(MediaStore.Downloads.IS_PENDING, 0);
                context.getContentResolver().update(uri, values, null, null);
            } else {
                //noinspection deprecation
                File dir = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS);
                if (!dir.exists() && !dir.mkdirs()) throw new IllegalStateException("no Downloads dir");
                File out = new File(dir, safeName);
                try (OutputStream os = new FileOutputStream(out)) {
                    os.write(data);
                }
            }
            Log.i(TAG, "saved " + data.length + " bytes as Downloads/" + safeName);
        } catch (Exception e) {
            Log.e(TAG, "saveBytes failed", e);
        }
    }

    @JavascriptInterface
    public void log(String message) {
        Log.i("vestrum-page", String.valueOf(message));
    }

    // ---- on-device LiteRT-LM engine (model picker + verified load) ----

    /** Engine loader status as JSON; polled by the model picker UI. */
    @JavascriptInterface
    public String engineState() {
        return EngineHost.engineStateJson();
    }

    /** Staged .litertlm files in the granted folder, as a JSON array. */
    @JavascriptInterface
    public String listModels() {
        return EngineHost.listModelsJson();
    }

    /** Start a background load of the named staged model (copy -> SHA-256 ->
     * pinned-manifest check -> LiteRT-LM engine). Returns JSON immediately. */
    @JavascriptInterface
    public String selectModel(String name) {
        return EngineHost.selectModel(name);
    }

    /** Open the system folder picker so the owner grants the staging folder. */
    @JavascriptInterface
    public void pickModelFolder() {
        EngineHost.pickModelFolder(activity);
    }

    /** Pinned engine identity JSON ({model, sha256}) once a verified model is
     * loaded, "" otherwise. The web app forwards it to the Rust core, which
     * pins every engine check to it. */
    @JavascriptInterface
    public String engineIdentity() {
        return EngineHost.engineIdentityJson();
    }

    // ---- device-only speech-to-text (mic in the composer) ----

    /** Start an on-device dictation session; returns JSON {started, error?}. */
    @JavascriptInterface
    public String startDictation(String lang) {
        return SpeechBridge.start(activity, lang);
    }

    /** Dictation status JSON, polled by the page while listening. */
    @JavascriptInterface
    public String speechState() {
        return SpeechBridge.stateJson();
    }

    /** Stop the on-device dictation session and destroy the recognizer
     * (idempotent). Called when the user stops dictation from the composer. */
    @JavascriptInterface
    public void stopDictation() {
        SpeechBridge.stop();
    }

    // ---- encrypted persistent vault for user-imported mail (VADR-002/005/013) ----
    // Narrow forwarders to VaultRuntime only; every method returns a clean
    // JSON envelope and never throws into the WebView. In a plain browser
    // this whole object is absent and the desk keeps its web behavior.

    /** Vault status JSON: {ready, schemaVersion, counts}. */
    @JavascriptInterface
    public String vaultStatus() {
        return VaultRuntime.statusJson();
    }

    /** Persisted user-imported mail JSON: {ready, items:[{occurrence_id,
     *  external_id, reviewed, raw_eml_base64}]}. */
    @JavascriptInterface
    public String vaultLoadPersisted() {
        return VaultRuntime.loadPersistedEmlsJson();
    }

    /** Persist one user-imported .eml (base64 raw bytes) with its review
     *  flag; returns {ok, occurrence_id?} or {ok:false, error}. */
    @JavascriptInterface
    public String vaultSaveEml(String externalId, String rawEmlBase64, boolean reviewed) {
        return VaultRuntime.saveEmlJson(externalId, rawEmlBase64, reviewed);
    }

    /** Set the exact review flag of one persisted source; returns {ok} or
     *  {ok:false, error}. */
    @JavascriptInterface
    public String vaultSetReviewed(String externalId, boolean reviewed) {
        return VaultRuntime.setReviewedByExternalIdJson(externalId, reviewed);
    }

    /** Delete one persisted source by its external id; returns {ok} or
     *  {ok:false, error}. */
    @JavascriptInterface
    public String vaultDeleteSource(String externalId) {
        return VaultRuntime.deleteByExternalIdJson(externalId);
    }

    /** Wipe the whole encrypted local account (Clear session); returns
     *  {ok, removed} or {ok:false, error}. */
    @JavascriptInterface
    public String vaultClear() {
        return VaultRuntime.clearAccountJson();
    }

    /** Hybrid (FTS5 lexical + on-device semantic) search over the encrypted
     *  vault of reviewed user-imported mail (ING-598 / VADR-018). Returns
     *  {ready:true, encoderId, hits:[{external_id, occurrence_id, start,
     *  end, text, rrf_score}]} — or {ready:false, hits:[]} when the store or
     *  the on-device embedding runtime is unavailable. Ranked external_ids
     *  only; Rust stays the sole authority for evidence and citations. */
    @JavascriptInterface
    public String vaultSearchHybrid(String query, int limit) {
        return VaultRuntime.searchHybridJson(query, limit);
    }

    /** Seed the bundled archive account ("bundled-clinton") inside the
     *  encrypted vault (ING-598 / VADR-018). itemsJson is a JSON array of
     *  {external_id, raw_eml_base64, reviewed}; idempotent (already-present
     *  external ids are skipped). Returns {ok:true, seeded, total} or
     *  {ok:false, error}. The bundled account is never returned by
     *  vaultLoadPersisted and never wiped by vaultClear. */
    @JavascriptInterface
    public String vaultSeedBundled(String itemsJson) {
        return VaultRuntime.seedBundledJson(itemsJson);
    }
}
