/**
 * 复制文本到系统剪贴板。
 *
 * 优先级：
 * 1. Tauri 桌面端：走官方 clipboard-manager 插件（原生写剪贴板，不受 WebView
 *    焦点 / 权限策略影响，是桌面端最可靠的路径）；
 * 2. 浏览器现代 API：`navigator.clipboard.writeText`；
 * 3. 旧版隐藏 textarea + `execCommand("copy")`（WebUI 非安全上下文或现代 API 被拒时兜底）。
 *
 * 任一路径成功即返回；全部失败才抛错，调用方据此如实提示，不能静默当成成功。
 */
export async function copyToClipboard(text: string): Promise<void> {
  if (isTauriRuntime() && (await tauriWriteText(text))) return;

  let modernOk = false;
  try {
    if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      modernOk = true;
    }
  } catch {
    // 权限被拒时继续走旧版路径。
  }
  if (modernOk) return;

  let legacyOk = false;
  try {
    legacyOk = legacyCopy(text);
  } catch {
    // 下面统一报错。
  }

  if (!legacyOk) {
    throw new Error("当前环境不允许写入剪贴板");
  }
}

/** 是否运行在 Tauri 桌面 WebView（WebUI 浏览器没有 `__TAURI_INTERNALS__`）。 */
function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/** 原生剪贴板写入；插件不可用 / 权限被拒时返回 false，交给后续兜底。 */
async function tauriWriteText(text: string): Promise<boolean> {
  try {
    const { writeText } = await import("@tauri-apps/plugin-clipboard-manager");
    await writeText(text);
    return true;
  } catch {
    return false;
  }
}

/** 隐藏 textarea + execCommand：WebView2 / 浏览器在用户点击回调内仍支持该方式。 */
function legacyCopy(text: string): boolean {
  if (typeof document === "undefined" || !document.body) return false;
  const previous = document.activeElement as HTMLElement | null;
  const textarea = document.createElement("textarea");
  textarea.value = text;
  textarea.setAttribute("readonly", "");
  textarea.style.position = "fixed";
  textarea.style.top = "-9999px";
  textarea.style.opacity = "0";
  document.body.appendChild(textarea);
  try {
    textarea.focus({ preventScroll: true });
    textarea.select();
    textarea.setSelectionRange(0, text.length);
    return document.execCommand("copy");
  } finally {
    document.body.removeChild(textarea);
    // 还原焦点：弹窗内有焦点陷阱，不还原会让「已复制」按钮失焦。
    previous?.focus?.({ preventScroll: true });
  }
}
