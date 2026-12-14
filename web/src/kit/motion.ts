import type { Transition } from "motion/react";

/** Humanistic Futurism motion identity: calm, tactile, purposeful. */
export const springSoft: Transition = { type: "spring", stiffness: 320, damping: 34 };
export const springSnappy: Transition = { type: "spring", stiffness: 420, damping: 30 };
export const easeCalm: Transition = { duration: 0.22, ease: [0.22, 1, 0.36, 1] };

export const MOTION = {
  springSoft,
  springSnappy,
  easeCalm,
  fadeSlide: {
    initial: { opacity: 0, y: 10 },
    animate: { opacity: 1, y: 0 },
    exit: { opacity: 0, y: 8 },
  },
} as const;
