import type { ReactNode } from "react";
import { Check } from "lucide-react";
import { cn } from "@/lib/utils";
import {
  Timeline,
  TimelineContent,
  TimelineHeader,
  TimelineIndicator,
  TimelineItem,
  TimelineSeparator,
  TimelineTitle,
} from "../reui/timeline";

export type Tone = "done" | "blocked" | "current" | "pending" | "unknown";
export type RailStep = { key: string; title: ReactNode; detail?: ReactNode; tone: Tone; onOpen?: () => void };

const dot: Record<Tone, string> = {
  done: "border-progress bg-progress text-background",
  blocked: "border-exception bg-exception-soft",
  current: "border-primary bg-card ring-3 ring-primary/15",
  pending: "border-border bg-card",
  unknown: "border-dashed border-muted-foreground/50 bg-card",
};

/** Vertical step list on the ReUI timeline; tones carry state, text carries the evidence. */
export function RailTimeline({ steps, label }: { steps: RailStep[]; label: string }) {
  const done = steps.filter((s) => s.tone === "done").length;
  return (
    <Timeline value={done} aria-label={label} className="ps-0.5">
      {steps.map((s, i) => (
        <TimelineItem
          key={s.key}
          step={i + 1}
          className="ms-6 group-data-[orientation=vertical]/timeline:ms-6 group-data-[orientation=vertical]/timeline:not-last:pb-3"
        >
          <TimelineHeader>
            <TimelineSeparator className="group-data-[orientation=vertical]/timeline:-left-[1.125rem] group-data-[orientation=vertical]/timeline:h-[calc(100%-0.875rem-0.25rem)] group-data-[orientation=vertical]/timeline:translate-y-4" />
            <TimelineIndicator
              className={cn(
                "flex size-3.5 items-center justify-center group-data-[orientation=vertical]/timeline:-left-[1.125rem] group-data-[orientation=vertical]/timeline:top-0.5",
                dot[s.tone],
              )}
            >
              {s.tone === "done" && <Check className="size-2.5" strokeWidth={3} />}
            </TimelineIndicator>
            <TimelineTitle className="line-clamp-2 text-[13px] leading-5">
              {s.onOpen ? (
                <button
                  type="button"
                  onClick={s.onOpen}
                  className="line-clamp-2 cursor-pointer text-left [overflow-wrap:anywhere] hover:underline focus-visible:underline focus-visible:outline-none"
                >
                  {s.title}
                </button>
              ) : (
                <span className="[overflow-wrap:anywhere]">{s.title}</span>
              )}
            </TimelineTitle>
          </TimelineHeader>
          {s.detail && (
            <TimelineContent
              className={cn(
                "line-clamp-2 text-xs leading-4 [overflow-wrap:anywhere]",
                s.tone === "blocked" && "text-exception-ink",
              )}
            >
              {s.detail}
            </TimelineContent>
          )}
        </TimelineItem>
      ))}
    </Timeline>
  );
}
