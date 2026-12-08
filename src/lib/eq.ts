/**
 * The little "now playing" equalizer: bars slide up and down inside a clipped box.
 *
 * - `transform: translateY` instead of `scaleY`: compositor-only, crisp at fractional display
 *   scaling, and the rounded caps don't get squashed.
 * - Phase comes from the document clock, so a row that's recreated (scrolling a virtual list,
 *   switching views) continues mid-bounce instead of restarting.
 * - Pausing eases the bars down to rest; resuming eases them back into the bounce.
 *
 * Usage: `<span class="bars" use:eq={playing}><i></i><i></i><i></i></span>`, where the bars are
 * full-height and the container has `overflow: hidden`. Pass an object to tune the motion.
 */

export type EqOptions = {
  playing: boolean;
  /** Length of one bounce, ms. */
  period?: number;
  /** How far down a bar sinks at the bottom of its bounce (fraction of its height). */
  low?: number;
  /** Where bars settle when paused (fraction of their height). Defaults to `low`. */
  rest?: number;
};

const EASE_MS = 260;
const STEPS = 16;
const tf = (y: number) => `translateY(${(y * 100).toFixed(2)}%)`;

export function eq(node: HTMLElement, opts: boolean | EqOptions) {
  const o = typeof opts === "boolean" ? { playing: opts } : opts;
  const PERIOD = o.period ?? 900;
  const LOW = o.low ?? 0.7;
  const REST = o.rest ?? LOW;
  /** Offset (fraction of the bar's height) at a point in the cycle: a smooth cosine bounce. */
  const offsetAt = (phase: number) => (LOW / 2) * (1 + Math.cos(2 * Math.PI * phase));
  // One cycle sampled into keyframes (linear between samples) so `offsetAt` matches it exactly.
  const LOOP: Keyframe[] = Array.from({ length: STEPS + 1 }, (_, k) => ({ transform: tf(offsetAt(k / STEPS)) }));
  const bars = Array.from(node.children) as HTMLElement[];
  const reduced = matchMedia("(prefers-reduced-motion: reduce)").matches;
  let anims: Animation[] = [];
  let state: boolean | null = null;

  const now = () => (document.timeline.currentTime as number | null) ?? performance.now();
  /** Each bar runs a third of a cycle apart. */
  const phase = (i: number, t: number) => (((t + (i * PERIOD) / bars.length) % PERIOD) + PERIOD) % PERIOD / PERIOD;
  const current = (i: number) => {
    const a = anims[i];
    if (!a) return REST;
    // Read where the bar actually is (it may be mid-ease); fall back to the loop's formula.
    const t = getComputedStyle(bars[i]).transform;
    if (t === "none") return offsetAt(phase(i, now()));
    return new DOMMatrixReadOnly(t).m42 / (bars[i].offsetHeight || 1);
  };

  function set(on: boolean) {
    if (on === state) return;
    const first = state === null;
    state = on;
    const from = bars.map((_, i) => (first ? (on ? null : REST) : current(i)));
    anims.forEach((a) => a.cancel());
    anims = bars.map((b, i) => {
      if (!on || reduced) {
        const rest = on ? LOW / 2 : REST;
        return b.animate([{ transform: tf(from[i] ?? rest) }, { transform: tf(rest) }], { duration: first ? 0 : EASE_MS, easing: "ease-out", fill: "forwards" });
      }
      const loop = b.animate(LOOP, { duration: PERIOD, iterations: Infinity });
      const t = now();
      if (from[i] == null) {
        loop.currentTime = phase(i, t) * PERIOD;
        return loop;
      }
      // Ease from where the bar is into the bounce, landing exactly on the loop's phase.
      loop.cancel();
      const landPhase = phase(i, t + EASE_MS);
      const ease = b.animate([{ transform: tf(from[i]!) }, { transform: tf(offsetAt(landPhase)) }], { duration: EASE_MS, easing: "ease-out", fill: "forwards" });
      ease.onfinish = () => {
        if (state !== true || anims[i] !== ease) return;
        const l = b.animate(LOOP, { duration: PERIOD, iterations: Infinity });
        l.currentTime = phase(i, now()) * PERIOD;
        anims[i] = l;
        ease.cancel();
      };
      return ease;
    });
  }

  set(o.playing);
  return {
    update: (next: boolean | EqOptions) => set(typeof next === "boolean" ? next : next.playing),
    destroy() {
      state = null;
      anims.forEach((a) => a.cancel());
    },
  };
}
