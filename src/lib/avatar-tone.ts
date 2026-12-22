/**
 * 账号头像色调：按名字哈希取固定色调，同一账号在卡片、弹窗等位置的颜色一致。
 * 色值跟随上游 AccountCard 的浅底/深色双主题样式。
 */
const AVATAR_TONES = [
  "bg-emerald-500/15 text-emerald-800 dark:text-emerald-300",
  "bg-violet-500/15 text-violet-800 dark:text-violet-300",
  "bg-sky-500/15 text-sky-800 dark:text-sky-300",
  "bg-amber-500/15 text-amber-800 dark:text-amber-300",
  "bg-rose-500/15 text-rose-800 dark:text-rose-300",
  "bg-teal-500/15 text-teal-800 dark:text-teal-300",
] as const;

export function avatarTone(name: string): string {
  let hash = 0;
  for (let i = 0; i < name.length; i += 1) hash = (hash * 31 + name.charCodeAt(i)) >>> 0;
  return AVATAR_TONES[hash % AVATAR_TONES.length];
}
