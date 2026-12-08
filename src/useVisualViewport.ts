// Keeps the layout on the *actual* visible viewport: the composer must sit
// above the real IME (visual viewport + Android adjustResize), never above a
// fake keyboard. Sets two CSS variables on :root:
//   --vvh  visualViewport height in px (the app shell height)
//   --ime  px the IME (or browser chrome) occludes at the bottom
// --ime is only the *residual* occlusion (innerHeight - vv.height), so when
// Android's native WindowInsets already shrank the WebView container
// (MainActivity.java), innerHeight == vv.height and --ime is exactly 0 — the
// composer is offset once, never twice.
export function applyVisualViewport() {
  const root = document.documentElement;
  const vv = window.visualViewport;
  if (vv) root.style.setProperty("--vvh", vv.height + "px");
  const ime = vv
    ? Math.max(0, window.innerHeight - vv.height - vv.offsetTop)
    : Math.max(0, window.innerHeight - root.clientHeight);
  root.style.setProperty("--ime", ime + "px");
}

export function initVisualViewport(): () => void {
  applyVisualViewport();
  const vv = window.visualViewport;
  vv?.addEventListener("resize", applyVisualViewport);
  vv?.addEventListener("scroll", applyVisualViewport);
  window.addEventListener("resize", applyVisualViewport);
  window.addEventListener("orientationchange", applyVisualViewport);
  return () => {
    vv?.removeEventListener("resize", applyVisualViewport);
    vv?.removeEventListener("scroll", applyVisualViewport);
    window.removeEventListener("resize", applyVisualViewport);
    window.removeEventListener("orientationchange", applyVisualViewport);
  };
}
