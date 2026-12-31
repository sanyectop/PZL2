import React from "react";
import ReactDOM from "react-dom/client";
import { ChakraProvider } from "@chakra-ui/react";
import App from "./App";
import NewLaunchScreen from "./NewLaunchScreen";
import { system } from "./theme";

// Keep the splash up long enough for its 200ms reveal to finish, then fade it
// out once the first app frame is on screen.
const SPLASH_MIN_VISIBLE_MS = 260;
const SPLASH_FADE_MS = 200;
const splash = document.getElementById("pz-splash");
const splashShownAt = performance.now();

// 「新启动界面（实验性）」：后台屏幕外 WebView2 窗口加载 index.html?overlay=loading，
// 只渲染轻量加载页，不挂完整启动器（避免第二个窗口触发 App 的启动逻辑与查询）。
const isOverlayLoading =
  new URLSearchParams(window.location.search).get("overlay") === "loading";

function dismissSplash() {
  if (!splash) {
    return;
  }
  const elapsed = performance.now() - splashShownAt;
  window.setTimeout(() => {
    splash.classList.add("is-hiding");
    window.setTimeout(() => splash.remove(), SPLASH_FADE_MS);
  }, Math.max(0, SPLASH_MIN_VISIBLE_MS - elapsed));
}

if (isOverlayLoading) {
  splash?.remove();
  document.title = "PZL2 New Launch Screen";
  ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
    <React.StrictMode>
      <NewLaunchScreen />
    </React.StrictMode>,
  );
} else {
  ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
    <React.StrictMode>
      <ChakraProvider value={system}>
        <App />
      </ChakraProvider>
    </React.StrictMode>,
  );

  // Two frames: one for React to commit the tree, one for the browser to paint it.
  window.requestAnimationFrame(() => window.requestAnimationFrame(dismissSplash));
}
