import React from "react";
import ReactDOM from "react-dom/client";
import "@fontsource-variable/bricolage-grotesque";
import App from "./App";
import "./index.css";
import { pagesAccountUrl, pagesDemoHostingEnabled } from "./lib/demo-mode";
import { applyTheme, getThemePreference, watchSystemTheme } from "./lib/theme";

if (pagesDemoHostingEnabled) {
  const url = pagesAccountUrl(window.location.href);
  if (url !== window.location.href) window.history.replaceState(window.history.state, "", url);
}

applyTheme(getThemePreference());
const stopWatchingSystemTheme = watchSystemTheme();
if (import.meta.hot) import.meta.hot.dispose(stopWatchingSystemTheme);

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
