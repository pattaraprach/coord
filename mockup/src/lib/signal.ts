import type { BadgeProps } from "@/components/reui/badge";
import type { DeliverableStatus, Evidence, Signal } from "@/data/fixtures";

export const signalOrder: Record<Signal, number> = {
  attention: 0,
  exception: 1,
  blocked: 2,
  progress: 3,
  settled: 4,
};

export const signalMeta: Record<
  Signal,
  { label: string; badge: BadgeProps["variant"]; bar: string; dot: string; ink: string; soft: string }
> = {
  attention: {
    label: "Needs you",
    badge: "warning-light",
    bar: "bg-attention",
    dot: "bg-attention",
    ink: "text-attention-ink",
    soft: "bg-attention-soft",
  },
  exception: {
    label: "Exception",
    badge: "destructive-light",
    bar: "bg-exception",
    dot: "bg-exception",
    ink: "text-exception-ink",
    soft: "bg-exception-soft",
  },
  blocked: {
    label: "Blocked",
    badge: "info-light",
    bar: "bg-blocked",
    dot: "bg-blocked",
    ink: "text-blocked-ink",
    soft: "bg-blocked-soft",
  },
  progress: {
    label: "Moving",
    badge: "success-light",
    bar: "bg-progress",
    dot: "bg-progress",
    ink: "text-progress-ink",
    soft: "bg-progress-soft",
  },
  settled: {
    label: "Settled",
    badge: "secondary",
    bar: "bg-border",
    dot: "bg-muted-foreground/40",
    ink: "text-muted-foreground",
    soft: "bg-muted",
  },
};

export const deliverableMeta: Record<DeliverableStatus, { label: string; badge: BadgeProps["variant"] }> = {
  verified: { label: "Verified", badge: "success-light" },
  waived: { label: "Waived", badge: "secondary" },
  "in-progress": { label: "In progress", badge: "info-light" },
  missing: { label: "Missing proof", badge: "destructive-light" },
  failed: { label: "Failed", badge: "destructive-light" },
  "not-started": { label: "Not started", badge: "outline" },
};

export const evidenceMeta: Record<Evidence["result"], { label: string; badge: BadgeProps["variant"] }> = {
  pass: { label: "Pass", badge: "success-light" },
  fail: { label: "Fail", badge: "destructive-light" },
  missing: { label: "Missing", badge: "destructive-outline" },
  pending: { label: "Unaccepted", badge: "warning-outline" },
};
