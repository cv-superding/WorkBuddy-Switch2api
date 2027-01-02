export type InfiniteTokenStar = "starred" | "unstarred" | "missingCli" | "loginRequired" | "unavailable";
const RESULTS: readonly string[] = ["starred", "unstarred", "missingCli", "loginRequired", "unavailable"];

// A fresh desktop verification is required in every view/session. Never persist unlocks.
export function createInfiniteTokenAccess(options: {
  invoke: (command: string) => Promise<unknown>;
  onChange: (status: InfiniteTokenStar) => void;
  onChecking: (checking: boolean) => void;
}) {
  let disposed = false;
  let pending: Promise<void> | null = null;
  return {
    check(): Promise<void> {
      if (disposed) return Promise.resolve();
      if (pending) return pending;
      options.onChecking(true);
      pending = (async () => {
        let status: InfiniteTokenStar = "unavailable";
        try {
          const result = await options.invoke("check_infinite_tokens_star");
          if (typeof result === "string" && RESULTS.includes(result)) status = result as InfiniteTokenStar;
        } catch { /* Failed verification locks the view. */ }
        if (!disposed) options.onChange(status);
      })().finally(() => {
        pending = null;
        if (!disposed) options.onChecking(false);
      });
      return pending;
    },
    dispose() { disposed = true; },
  };
}
