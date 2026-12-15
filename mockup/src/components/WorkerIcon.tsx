import { useEffect, useState } from "react";
import { TriangleAlert } from "lucide-react";
import working from "@/assets/workers/working.webp";
import quick from "@/assets/workers/quick.webp";
import resting from "@/assets/workers/resting.webp";
import workingStill from "@/assets/workers/working-still.webp";
import restingStill from "@/assets/workers/resting-still.webp";
import type { Reservation } from "@/data/fixtures";
import { useMediaQuery } from "@/lib/use-media-query";

const labels = { held: "Waiting", running: "Working", silent: "Stalled" };

export function WorkerIcon({ state, compact = false, label }: { label?: string; state: Reservation["state"]; compact?: boolean }) {
  const reduced = useMediaQuery("(prefers-reduced-motion: reduce)");
  const [playing, setPlaying] = useState(!compact);
  const asleep = state === "held";
  const duration = asleep ? 3200 : compact ? 2050 : 4310;
  const animate = playing && !reduced && state !== "silent";

  useEffect(() => {
    if (!animate) return;
    const end = window.setTimeout(() => setPlaying(false), duration);
    return () => window.clearTimeout(end);
  }, [animate, duration]);

  if (state === "silent") {
    return <span className="grid size-8 shrink-0 place-items-center text-exception-ink" role="img" aria-label="Stalled">
      <TriangleAlert className="size-4" />
    </span>;
  }

  const motion = asleep ? resting : compact ? quick : working;
  const still = asleep ? restingStill : workingStill;
  // WebP stores the first frame as a smaller rectangle within the animation canvas.
  const frame = asleep ? [98, 54, 187, 162] : [44, 20, 241, 196];
  const [x, y, width, height] = animate ? [0, 0, 300, 240] : frame;
  const scale = (compact ? 32 : 56) / (asleep ? 200 : 260);
  return (
    <span
      className={compact ? "relative block size-8 shrink-0" : "relative block h-12 w-14 shrink-0"}
      onPointerEnter={() => setPlaying(true)}
      title={label ?? labels[state]}
    >
      <img
        className="pointer-events-none absolute max-w-none select-none"
        src={animate ? motion : still}
        alt={label ?? labels[state]}
        style={{
          imageRendering: "pixelated",
          width: width * scale,
          height: height * scale,
          left: `calc(50% + ${(x - (asleep ? 192 : 155)) * scale}px)`,
          top: `calc(50% + ${(y - (asleep ? 125 : 118)) * scale}px)`,
        }}
      />
    </span>
  );
}
