package org.vestrum.desk;

import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.graphics.Insets;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.util.Log;
import android.view.View;
import android.view.WindowInsets;
import android.webkit.ValueCallback;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.FrameLayout;
import android.widget.TextView;

import org.vestrum.desk.engine.EngineHost;
import org.vestrum.desk.store.VaultRuntime;

/**
 * Debug shell for the Vestrum evidence desk. Hosts the unmodified production
 * web build (bundled under assets/www) in a WebView that loads it from the
 * on-device loopback server at http://127.0.0.1:5173 — the same origin the
 * web preview and the Splash transport policy (src/splashPolicy.ts) already
 * trust. Navigation anywhere else is refused, so the app has no external
 * server, relay or cloud dependency.
 *
 * The on-device LiteRT-LM engine (EngineHost) additionally listens on
 * 127.0.0.1:8000 — the fixed engine address the same policy allows — and only
 * ever loads a model file whose SHA-256 matches the pinned manifest.
 */
public final class MainActivity extends Activity {
    private static final String TAG = "vestrum-shell";
    private static final int FILE_CHOOSER_REQUEST = 4711;

    private LoopbackServer server;
    private WebView webView;
    private ValueCallback<Uri[]> fileChooserCallback;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        server = new LoopbackServer(getAssets());
        if (!server.start()) {
            TextView error = new TextView(this);
            error.setText("Vestrum could not start its local desk server on 127.0.0.1:5173.");
            setContentView(error);
            return;
        }
        // On-device engine endpoint (127.0.0.1:8000, loopback only) + model host.
        EngineHost.start(this);
        // Staged encrypted user-import store (filesDir/vault.db, Keystore-wrapped
        // DEK). Fail-safe: logs a warning and continues without it when
        // libvestrumstore.so or the Keystore is unavailable.
        VaultRuntime.init(this);
        if (BuildConfig.DEBUG) WebView.setWebContentsDebuggingEnabled(true);

        webView = new WebView(this);
        webView.getSettings().setJavaScriptEnabled(true);
        webView.getSettings().setDomStorageEnabled(true);
        webView.getSettings().setAllowFileAccess(false);
        webView.getSettings().setAllowContentAccess(false);
        webView.getSettings().setMediaPlaybackRequiresUserGesture(true);
        webView.addJavascriptInterface(new HostBridge(this), "vestrumAndroid");
        webView.setWebViewClient(new WebViewClient() {
            @Override
            public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                String url = request.getUrl().toString();
                if (url.startsWith(LoopbackServer.ORIGIN + "/")) return false; // load inside the app
                Log.w(TAG, "blocked external navigation: " + url);
                return true; // refuse everything else
            }

            @Override
            public void onPageFinished(WebView view, String url) {
                Log.i(TAG, "page finished: " + url);
            }
        });
        webView.setWebChromeClient(new WebChromeClient() {
            @Override
            public boolean onShowFileChooser(WebView view, ValueCallback<Uri[]> callback,
                                             FileChooserParams params) {
                if (fileChooserCallback != null) fileChooserCallback.onReceiveValue(null);
                fileChooserCallback = callback;
                Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
                intent.addCategory(Intent.CATEGORY_OPENABLE);
                intent.setType("*/*");
                intent.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, false);
                try {
                    startActivityForResult(Intent.createChooser(intent, "Choose file"),
                            FILE_CHOOSER_REQUEST);
                } catch (ActivityNotFoundException e) {
                    fileChooserCallback.onReceiveValue(null);
                    fileChooserCallback = null;
                }
                return true;
            }

            @Override
            public boolean onConsoleMessage(android.webkit.ConsoleMessage message) {
                Log.i("vestrum-console", message.message() + " (" + message.sourceId() + ":"
                        + message.lineNumber() + ")");
                return true;
            }
        });
        // Edge-to-edge layout is enforced from targetSdk 35 (this app targets
        // SDK 37), so android:windowSoftInputMode="adjustResize" alone no
        // longer resizes the WebView when the soft keyboard opens. Wrap the
        // WebView in a container and consume the window insets ourselves:
        // system bars + display cutout pad all four edges and the IME height
        // pads the bottom (max of the two), which physically shrinks the
        // WebView to the exact space left above the real keyboard. The web
        // layer then sees window.innerHeight == visualViewport.height, so
        // useVisualViewport.ts computes --ime = 0 and the composer is never
        // double-offset (src/useVisualViewport.ts, src/style.css).
        FrameLayout root = new FrameLayout(this);
        root.addView(webView, new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT));
        root.setOnApplyWindowInsetsListener((container, insets) -> {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                Insets bars = insets.getInsets(
                        WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
                Insets ime = insets.getInsets(WindowInsets.Type.ime());
                container.setPadding(bars.left, bars.top, bars.right,
                        Math.max(bars.bottom, ime.bottom));
                return WindowInsets.CONSUMED;
            }
            // API 26-29 has no typed IME insets; under adjustResize the system
            // window insets already include the visible soft keyboard.
            container.setPadding(
                    insets.getSystemWindowInsetLeft(),
                    insets.getSystemWindowInsetTop(),
                    insets.getSystemWindowInsetRight(),
                    insets.getSystemWindowInsetBottom());
            return insets.consumeSystemWindowInsets();
        });
        setContentView(root);
        root.requestApplyInsets();
        // Dark status-bar and navigation-bar icons on Vestrum's warm light paper background.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            android.view.WindowInsetsController ctrl = getWindow().getInsetsController();
            if (ctrl != null) {
                int mask = android.view.WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
                        | android.view.WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
                ctrl.setSystemBarsAppearance(mask, mask);
            }
        }
        webView.loadUrl(LoopbackServer.ORIGIN + "/index.html");
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        if (requestCode == EngineHost.TREE_REQUEST) {
            EngineHost.onTreeResult(this, resultCode, data);
            return;
        }
        if (requestCode == FILE_CHOOSER_REQUEST && fileChooserCallback != null) {
            Uri[] results = WebChromeClient.FileChooserParams.parseResult(resultCode, data);
            fileChooserCallback.onReceiveValue(results);
            fileChooserCallback = null;
            return;
        }
        super.onActivityResult(requestCode, resultCode, data);
    }

    @Override
    public void onRequestPermissionsResult(int requestCode, String[] permissions, int[] grantResults) {
        if (requestCode == SpeechBridge.REQUEST_RECORD_AUDIO) {
            SpeechBridge.onPermissionResult(this, requestCode, grantResults);
            return;
        }
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
    }

    @Override
    public void onBackPressed() {
        if (webView != null && webView.canGoBack()) webView.goBack();
        else super.onBackPressed();
    }

    @Override
    protected void onDestroy() {
        if (webView != null) {
            webView.destroy();
            webView = null;
        }
        if (server != null) {
            server.stop();
            server = null;
        }
        EngineHost.stop();
        SpeechBridge.stop();
        VaultRuntime.release();
        super.onDestroy();
    }
}
