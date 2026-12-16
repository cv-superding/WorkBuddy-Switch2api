import type { TransferScan } from "./types";

/** 短暂复用成功扫描，避免侧栏往返或 StrictMode 重挂载反复遍历磁盘。 */
export function createTransferScanLoader(
  request: (edition: string) => Promise<TransferScan>,
  maxAgeMs = 60_000,
) {
  const entries = new Map<string, {
    current: TransferScan | null;
    loadedAt: number;
    pending: Promise<TransferScan> | null;
  }>();

  function entry(edition: string) {
    let state = entries.get(edition);
    if (!state) {
      state = { current: null, loadedAt: 0, pending: null };
      entries.set(edition, state);
    }
    return state;
  }

  function load(edition: string, refresh = false): Promise<TransferScan> {
    const state = entry(edition);
    if (state.pending) return state.pending;
    if (!refresh && state.current && Date.now() - state.loadedAt < maxAgeMs) {
      return Promise.resolve(state.current);
    }
    state.pending = request(edition)
      .then((next) => {
        state.current = next;
        state.loadedAt = Date.now();
        return next;
      })
      .finally(() => { state.pending = null; });
    return state.pending;
  }

  return {
    current: (edition: string) => entry(edition).current,
    load,
    // 导入完成后下一次扫描必须反映新文件，进行中的旧扫描也不能写回当前缓存。
    invalidate: (edition: string) => { entries.delete(edition); },
  };
}
