const day = 86400000;

export const daysSince = (at: number, now: number) => Math.max(0, Math.floor((now - at) / day));

export function ago(at: number, now: number) {
  if (!Number.isFinite(at) || at <= 0) return "Unknown";
  const days = daysSince(at, now);
  if (days === 0) return "Today";
  if (days === 1) return "Yesterday";
  return days + "d ago";
}

export const shortDate = (at: number) =>
  new Date(at).toLocaleString("en-GB", { timeZone: "Asia/Bangkok", day: "numeric", month: "short" });
