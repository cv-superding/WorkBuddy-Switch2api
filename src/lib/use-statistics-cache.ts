import { useSyncExternalStore } from "react";
import { getCachedCreditStatistics, getCachedTokenStatistics, subscribeStatistics } from "./api";

const noSnapshot = () => undefined;

export function useCachedTokenStatistics(days?: number) {
  return useSyncExternalStore(subscribeStatistics, () => getCachedTokenStatistics(days), noSnapshot);
}

export function useCachedCreditStatistics() {
  return useSyncExternalStore(subscribeStatistics, getCachedCreditStatistics, noSnapshot);
}
