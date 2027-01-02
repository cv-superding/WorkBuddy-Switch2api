import { useCallback, useEffect, useRef, useState, type PointerEvent } from 'react';
import { AGENT_REACTION_MS, CARE_MOODS, CARE_REACTION_MS, MOOD_LABELS, agentMood, cometMood, hasRecentAgentActivity, reactionRemaining, type CometMood } from '@/lib/comet-behavior';
import type { CareAction } from '@/lib/companion-care';
import { useAgentWatch } from '@/stores/agent-watch';
import { useCompanionCare } from '@/stores/companion-care';
import { updatePet, useDesktopPet } from '@/stores/desktop-pet';

/** Transient reactions expire independently of the underlying work or sleep state. */
export function useCometBehavior(dragging = false, resting = false) {
  const prefs = useDesktopPet(s => s.prefs);
  const { latest, snapshot, prefs: alerts } = useAgentWatch();
  const care = useCompanionCare(s => s.care);
  const catRef = useRef<SVGSVGElement>(null);
  const [notice, setNotice] = useState<typeof latest>(null);
  const [interaction, setInteraction] = useState<{ mood: CometMood; at: number; id: number } | null>(null);
  const [stretching, setStretching] = useState(false);
  const [clock, setClock] = useState(Date.now);
  const [systemReducedMotion, setSystemReducedMotion] = useState(() => window.matchMedia?.('(prefers-reduced-motion: reduce)').matches ?? false);
  const reducedMotion = prefs.reducedMotion || systemReducedMotion;
  const sequence = useRef(0);
  const interact = useCallback((action: CareAction, at = Date.now()) => {
    setInteraction({ mood: CARE_MOODS[action], at, id: ++sequence.current });
    setStretching(false);
  }, []);
  useEffect(() => {
    const media = window.matchMedia?.('(prefers-reduced-motion: reduce)');
    if (!media) return;
    const sync = () => setSystemReducedMotion(media.matches);
    sync();
    media.addEventListener('change', sync);
    return () => media.removeEventListener('change', sync);
  }, []);

  useEffect(() => {
    const remaining = latest && alerts.enabled ? reactionRemaining(latest.at, AGENT_REACTION_MS) : 0;
    setNotice(remaining ? latest : null);
    if (!remaining) return;
    const timer = window.setTimeout(() => setNotice(null), remaining);
    return () => window.clearTimeout(timer);
  }, [latest?.id, latest?.at, latest?.kind, alerts.enabled]);

  useEffect(() => {
    if (!interaction) return;
    const timer = window.setTimeout(() => setInteraction(null), reactionRemaining(interaction.at, CARE_REACTION_MS));
    return () => window.clearTimeout(timer);
  }, [interaction]);

  useEffect(() => {
    const actions = [['feed', care.lastFed], ['play', care.lastPlayed], ['pat', care.lastPatted]] as const;
    const recent = [...actions].sort((a, b) => b[1] - a[1])[0];
    if (reactionRemaining(recent[1], CARE_REACTION_MS)) interact(recent[0], recent[1]);
  }, [care.lastFed, care.lastPlayed, care.lastPatted, interact]);

  useEffect(() => {
    setClock(Date.now());
    const remaining = reactionRemaining(snapshot.checkedAt, 90_000);
    if (!remaining) return;
    const timer = window.setTimeout(() => setClock(Date.now()), remaining + 1);
    return () => window.clearTimeout(timer);
  }, [snapshot.checkedAt]);

  const active = alerts.enabled && hasRecentAgentActivity(snapshot.checkedAt, snapshot.sources, clock);
  const sleeping = prefs.sleeping || resting;
  useEffect(() => {
    setStretching(false);
    if (!prefs.idleMotion || reducedMotion || sleeping || active || dragging || interaction || notice) return;
    let pause: number | undefined;
    let reset: number | undefined;
    const stretch = () => {
      setStretching(true);
      reset = window.setTimeout(() => { setStretching(false); pause = window.setTimeout(stretch, 32_000); }, 2000);
    };
    pause = window.setTimeout(stretch, 32_000);
    return () => { window.clearTimeout(pause); window.clearTimeout(reset); };
  }, [prefs.idleMotion, reducedMotion, sleeping, active, dragging, interaction, notice]);

  const mood = cometMood({ dragging, interaction: interaction?.mood ?? null, reaction: notice ? agentMood(notice.kind) : null, sleeping, active, stretching });
  const lookAt = useCallback((event: PointerEvent<HTMLElement>) => {
    if (!catRef.current || reducedMotion || event.pointerType !== 'mouse') return;
    const bounds = event.currentTarget.getBoundingClientRect();
    const gaze = catRef.current.querySelector<SVGGElement>('.comet-gaze');
    if (!gaze) return;
    const x = Math.max(-3, Math.min(3, (event.clientX - bounds.left - bounds.width / 2) / bounds.width * 6));
    const y = Math.max(-2, Math.min(2, (event.clientY - bounds.top - bounds.height / 2) / bounds.height * 4));
    gaze.style.transform = `translate(${x}px, ${y}px)`;
  }, [reducedMotion]);
  const lookAway = useCallback(() => {
    catRef.current?.querySelector<SVGGElement>('.comet-gaze')?.style.removeProperty('transform');
  }, []);
  const toggleSleep = () => {
    setInteraction(null);
    setStretching(false);
    updatePet({ sleeping: !prefs.sleeping });
  };
  return { mood, label: notice && !interaction && !dragging ? '任务有新状态' : MOOD_LABELS[mood], notice: alerts.bubbles ? notice : null, dismissNotice: () => setNotice(null), interact, toggleSleep, reducedMotion, catRef, lookAt, lookAway };
}
