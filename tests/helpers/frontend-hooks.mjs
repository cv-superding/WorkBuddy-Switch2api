// Drive the actual component's hooks without a DOM or a React testing dependency.
// Rendering and committing are separate so every effect sees its render's snapshot.
export { lazy, Suspense } from "react";

let active;
let location = { pathname: "/", search: "", hash: "", state: null };
let navigations = [];

export function getNavigations() {
  return navigations;
}

export function clearNavigations() {
  navigations = [];
}

function slot(initial) {
  if (!active) throw new Error("Render hooks through createHookDriver");
  const index = active.cursor++;
  return active.slots[index] ??= initial();
}

export function useState(initial) {
  const state = slot(() => ({ value: typeof initial === "function" ? initial() : initial }));
  return [state.value, (next) => {
    state.value = typeof next === "function" ? next(state.value) : next;
  }];
}

export function useRef(initial) {
  return slot(() => ({ current: initial }));
}

export function useMemo(factory, dependencies) {
  const state = slot(() => ({}));
  if (!dependencies || !state.dependencies ||
      dependencies.some((value, index) => !Object.is(value, state.dependencies[index]))) {
    state.value = factory();
    state.dependencies = dependencies;
  }
  return state.value;
}

export function useCallback(callback, dependencies) {
  return useMemo(() => callback, dependencies);
}

export function useEffect(effect, dependencies) {
  const driver = active;
  const state = slot(() => ({}));
  if (!dependencies || !state.dependencies ||
      dependencies.some((value, index) => !Object.is(value, state.dependencies[index]))) {
    driver.pending.push(() => {
      state.cleanup?.();
      state.effect = effect;
      state.dependencies = dependencies;
      state.cleanup = effect();
    });
  }
}

export const useLayoutEffect = useEffect;
export const useSyncExternalStore = (_subscribe, snapshot) => snapshot();

export function createHookDriver(Component) {
  const driver = { slots: [], cursor: 0, pending: [] };
  return {
    render() {
      driver.cursor = 0;
      active = driver;
      try {
        return Component();
      } finally {
        active = undefined;
      }
    },
    commit() {
      for (const effect of driver.pending.splice(0)) effect();
    },
    // React StrictMode replays the committed effects without resetting refs.
    replayEffects() {
      for (const state of driver.slots) state.cleanup?.();
      for (const state of driver.slots) {
        if (state.effect) state.cleanup = state.effect();
      }
    },
    unmount() {
      for (const state of driver.slots) state.cleanup?.();
    },
  };
}

export function setLocation(next) {
  location = { pathname: "/", search: "", hash: "", state: null, ...next };
}

export function useLocation() {
  return location;
}

export function useNavigate() {
  return (...args) => navigations.push(args);
}

export function useSearchParams() {
  return [new URLSearchParams(location.search), () => {}];
}

export const BrowserRouter = () => null;
export const HashRouter = BrowserRouter;
export const Link = BrowserRouter;
export const Navigate = BrowserRouter;
export const NavLink = BrowserRouter;
export const Outlet = BrowserRouter;
export const Route = BrowserRouter;
export const Routes = BrowserRouter;
