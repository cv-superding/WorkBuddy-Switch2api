export interface GithubBrowserLogin {
  id: string;
  phase: "starting" | "authorizing" | "complete" | "failed" | "missingCli" | "expired" | "cancelled";
  userCode: string | null;
  browserOpened: boolean;
}
type Invoke = (command: string, args?: Record<string, unknown>) => Promise<unknown>;

// The controller owns one login. Closing its view invalidates late starts and polls.
export function createGithubBrowserLogin(options: {
  invoke: Invoke;
  onUpdate: (state: GithubBrowserLogin) => void;
  onComplete: () => void;
  schedule?: typeof setTimeout;
  unschedule?: typeof clearTimeout;
}) {
  const schedule = options.schedule ?? setTimeout;
  const unschedule = options.unschedule ?? clearTimeout;
  let generation = 0;
  let active = false;
  let id: string | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const cancelNative = (session: string) => void options.invoke("cancel_companion_github_login", { id: session }).catch(() => {});

  function accept(state: GithubBrowserLogin, request: number) {
    if (request !== generation) { if (state.id) cancelNative(state.id); return; }
    id = state.id;
    options.onUpdate(state);
    if (state.phase === "starting" || state.phase === "authorizing") {
      timer = schedule(() => void poll(request), 1000);
    } else {
      active = false;
      if (state.phase === "complete") options.onComplete();
    }
  }
  function fail(request: number) {
    if (request !== generation) return;
    if (id) cancelNative(id);
    active = false;
    options.onUpdate({ id: id ?? "", phase: "failed", userCode: null, browserOpened: false });
  }
  async function poll(request: number) {
    if (request !== generation || !active) return;
    try { accept(await options.invoke("get_companion_github_login", { id }) as GithubBrowserLogin, request); }
    catch { fail(request); }
  }
  return {
    async start() {
      if (active) return;
      active = true;
      id = undefined;
      const request = ++generation;
      options.onUpdate({ id: "", phase: "starting", userCode: null, browserOpened: false });
      try { accept(await options.invoke("start_companion_github_login") as GithubBrowserLogin, request); }
      catch { fail(request); }
    },
    cancel() {
      ++generation;
      active = false;
      if (timer !== undefined) unschedule(timer);
      timer = undefined;
      if (id) cancelNative(id);
      id = undefined;
    },
  };
}
