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

// Update before React and Radix handle activation, including inside their portals.
const inputRoot = document.documentElement;
function setInputMode(mode: "keyboard" | "pointer" | "hover") {
  if (inputRoot.dataset.uiInput !== mode) inputRoot.dataset.uiInput = mode;
}
const setKeyboardInput = () => setInputMode("keyboard");
const setPointerInput = () => setInputMode("pointer");
function setHoverInput(event: PointerEvent) {
  if (event.pointerType !== "touch" && (event.movementX || event.movementY) && inputRoot.dataset.uiInput !== "pointer") {
    setInputMode("hover");
  }
}
document.addEventListener("keydown", setKeyboardInput, true);
document.addEventListener("pointerdown", setPointerInput, true);
document.addEventListener("pointermove", setHoverInput, true);

if (import.meta.hot) {
  import.meta.hot.dispose(() => {
    document.removeEventListener("keydown", setKeyboardInput, true);
    document.removeEventListener("pointerdown", setPointerInput, true);
    document.removeEventListener("pointermove", setHoverInput, true);
    delete inputRoot.dataset.uiInput;
  });
}

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
