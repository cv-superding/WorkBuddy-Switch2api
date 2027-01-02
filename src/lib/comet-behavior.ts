import type { CareAction } from './companion-care';

export type CometMood = 'awake' | 'sleep' | 'alert' | 'happy' | 'working' | 'eat' | 'play' | 'carried' | 'stretch';
export const AGENT_REACTION_MS = 8500;
export const CARE_REACTION_MS = 1800;
export const CARE_MOODS: Record<CareAction, CometMood> = { feed: 'eat', play: 'play', pat: 'happy' };
export const MOOD_LABELS: Record<CometMood, string> = {
  awake: '陪你待命中', sleep: '呼噜，睡一会儿', alert: '任务需要你留意', happy: '好喜欢你的摸摸',
  working: '留意任务中', eat: '开饭啦', play: '一起玩球吧', carried: '轻轻放下我', stretch: '伸个懒腰',
};

export function reactionRemaining(at: number, duration: number, now = Date.now()) {
  if (!Number.isFinite(at) || !Number.isFinite(now) || !Number.isFinite(duration) || duration <= 0 || at <= 0 || at > now) return 0;
  return Math.max(0, duration - (now - at));
}

export function agentMood(kind: 'complete' | 'reply' | 'error' | 'cancelled'): CometMood {
  return kind === 'complete' || kind === 'reply' ? 'happy' : 'alert';
}

/** Local log activity is only a recent activity signal, not proof that a task is still running. */
export function hasRecentAgentActivity(checkedAt: number, sources: { active: number }[], now = Date.now()) {
  return reactionRemaining(checkedAt, 90_000, now) > 0 && sources.some(s => Number.isFinite(s.active) && s.active > 0);
}

export function cometMood(input: { dragging: boolean; interaction: CometMood | null; reaction: CometMood | null; sleeping: boolean; active: boolean; stretching: boolean }): CometMood {
  if (input.dragging) return 'carried';
  if (input.interaction) return input.interaction;
  if (input.reaction) return input.reaction;
  if (input.sleeping) return 'sleep';
  if (input.active) return 'working';
  return input.stretching ? 'stretch' : 'awake';
}
