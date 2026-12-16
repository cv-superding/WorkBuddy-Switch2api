import { createPath, parsePath } from "react-router-dom";

export const DEMO_UNAVAILABLE_MESSAGE = "演示模式下不可操作";

/** Public demo and README screenshot builds share the same read-only frontend runtime. */
export const demoModeEnabled =
  import.meta.env.VITE_DEMO_MODE === "1" || import.meta.env.VITE_SCREENSHOT_DEMO === "1";

/** GitHub Pages needs project-relative assets and hash routes; other demo/dev builds do not. */
export const pagesDemoHostingEnabled = import.meta.env.VITE_PAGES_DEMO === "1";

/** 在 HashRouter 启动前迁移旧版账号链接，避免侧栏导航反复套用 # 前的版本参数。 */
export function pagesAccountUrl(href: string): string {
  const url = new URL(href);
  const legacy = url.searchParams.get("tab");
  if (legacy !== "domestic" && legacy !== "international") return href;

  const route = parsePath(url.hash.slice(1));
  if (route.pathname && route.pathname !== "/") return href;

  url.searchParams.delete("tab");
  const params = new URLSearchParams(route.search);
  const current = params.get("tab");
  if (current !== "domestic" && current !== "international") {
    params.set("tab", legacy);
    url.hash = createPath({ ...route, search: params.toString() });
  }
  return url.href;
}
