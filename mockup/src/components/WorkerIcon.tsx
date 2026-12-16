import { TriangleAlert } from "lucide-react";
import hammering from "@/assets/workers/grumpy-orc-hammering-v3.webp";
import workingStill from "@/assets/workers/working-still.webp";
import type { Reservation } from "@/data/fixtures";
import { useMediaQuery } from "@/lib/use-media-query";
import { useWorkerArt } from "./worker-art";
import { OrcSprite } from "./OrcSprite";

const labels = { held: "Waiting", running: "Working", silent: "Stalled" };

type WorkerIconProps = {
  label?: string;
  state: Reservation["state"];
  compact?: boolean;
};

export function WorkerIcon({ state, compact = false, label = labels[state] }: WorkerIconProps) {
  const art = useWorkerArt(state);
  const reduced = useMediaQuery("(prefers-reduced-motion: reduce)");
  if (state === "silent") {
    return (
      <span className="grid size-8 shrink-0 place-items-center text-exception-ink" role="img" aria-label={label}>
        <TriangleAlert className="size-4" />
      </span>
    );
  }

  return (
    <span className={compact ? "relative block size-8 shrink-0" : "relative block h-12 w-14 shrink-0"} title={label}>
      {art ? (
        <img className="size-full object-contain" src={reduced ? art.still : art.image} alt={label} />
      ) : state === "held" ? (
        <OrcSprite animation="sleeping-worker" label={label} />
      ) : (
        <HammeringWorker compact={compact} label={label} reduced={reduced} />
      )}
    </span>
  );
}

function HammeringWorker({ compact, label, reduced }: { compact: boolean; label: string; reduced: boolean }) {
  // The first WebP frame is a subrectangle of the 300 × 240 animation canvas.
  const [x, y, width, height] = reduced ? [44, 20, 241, 196] : [0, 0, 300, 240];
  const scale = (compact ? 32 : 56) / 260;
  return (
    <img
      className="pointer-events-none absolute max-w-none select-none"
      src={reduced ? workingStill : hammering}
      alt={label}
      style={{
        imageRendering: "pixelated",
        width: width * scale,
        height: height * scale,
        left: `calc(50% + ${(x - 155) * scale}px)`,
        top: `calc(50% + ${(y - 118) * scale}px)`,
      }}
    />
  );
}
