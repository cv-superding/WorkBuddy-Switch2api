/**
 * 轻量 i18n：零依赖、模块级 `t()`，任何位置（组件、工具函数、常量表）都能调。
 *
 * 为什么不用 react-i18next：
 * - 只有 5 种语言、几百条文案，引入 i18next + 插件链反而更重；
 * - 模块级 `t()` 能直接在**模块作用域**（如路由标签表、常量数组）使用，
 *   不受 hook 作用域限制 —— 全量迁移时不会被迫改结构。
 *
 * 切换语言时通过 `subscribe` 通知顶层重渲染；`useLang()` 是 React 侧入口。
 */

import { useEffect, useState } from "react";

import { DICT } from "./locales";

export const LANGS = [
  { id: "zh-CN", label: "简体中文" },
  { id: "en", label: "English" },
  { id: "zh-TW", label: "繁體中文" },
  { id: "ja", label: "日本語" },
  { id: "ru", label: "Русский" },
] as const;

export type Lang = (typeof LANGS)[number]["id"];

const STORAGE_KEY = "wb-switch:language";

function isLang(v: string): v is Lang {
  return LANGS.some((l) => l.id === v);
}

/** 优先用用户选过的；否则跟随系统语言，认不出就简体中文。 */
function detect(): Lang {
  try {
    const saved = localStorage.getItem(STORAGE_KEY);
    if (saved && isLang(saved)) return saved;
  } catch {
    /* 隐私模式 / 无 localStorage */
  }
  const nav = typeof navigator !== "undefined" ? navigator.language || "" : "";
  if (/^zh-(TW|HK|MO|Hant)/i.test(nav)) return "zh-TW";
  if (/^zh/i.test(nav)) return "zh-CN";
  if (/^ja/i.test(nav)) return "ja";
  if (/^ru/i.test(nav)) return "ru";
  if (/^en/i.test(nav)) return "en";
  return "zh-CN";
}

let current: Lang = detect();
const listeners = new Set<() => void>();

function syncHtmlLang() {
  if (typeof document !== "undefined") document.documentElement.lang = current;
}
syncHtmlLang();

export function getLang(): Lang {
  return current;
}

export function setLang(lang: Lang) {
  if (!isLang(lang) || lang === current) return;
  current = lang;
  try {
    localStorage.setItem(STORAGE_KEY, lang);
  } catch {
    /* 忽略 */
  }
  syncHtmlLang();
  listeners.forEach((fn) => fn());
}

export function subscribeLang(fn: () => void): () => void {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

/**
 * 取一条文案。字典缺该 key 时返回 key 本身（便于发现漏翻），
 * 不回退到中文 —— 避免英文界面里混进中文。
 */
export function t(key: string, vars?: Record<string, string | number | null | undefined>): string {
  let s: string;
  if (current === "zh-CN") {
    // 中文：旧式 key（settings.* / nav.*）查表；中文原文 key 直接返回原文
    s = DICT["zh-CN"][key] ?? key;
  } else {
    // 其他语言：本语言 → 英文映射（locales-ui 的 key 是中文原文）→ 旧 zh-CN 表 → key
    s = (DICT[current] || {})[key] ?? DICT["en"][key] ?? DICT["zh-CN"][key] ?? key;
  }
  if (vars) {
    for (const [k, v] of Object.entries(vars)) {
      s = s.split(`{${k}}`).join(String(v ?? ""));
    }
  }
  return s;
}

/**
 * React 侧入口：订阅语言变化并返回当前语言。
 * 放在用到 `t()` 的最外层组件里（App / 页面根），切换语言时整棵树重渲染。
 */
export function useLang(): Lang {
  const [lang, setLocal] = useState<Lang>(current);
  useEffect(() => {
    setLocal(current);
    return subscribeLang(() => setLocal(current));
  }, []);
  return lang;
}
