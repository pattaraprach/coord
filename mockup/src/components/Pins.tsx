import { createContext, useContext, useState, type ReactNode } from "react";
import { Pin, PinOff } from "lucide-react";
import { Button } from "./ui/button";

type Changes = { added: string[]; removed: string[] };
type Selection = { ids: string[]; toggle: (id: string) => void; reset: () => void; changed: boolean; warning: string };
const Pins = createContext<Selection | null>(null);
const empty: Changes = { added: [], removed: [] };

function read(key: string) {
  try {
    const value = JSON.parse(localStorage.getItem(key) || "null");
    if (value === null) return { ...empty, warning: "" };
    if ([value.added, value.removed].every(list => Array.isArray(list) && list.every(id => typeof id === "string")))
      return { added: value.added as string[], removed: value.removed as string[], warning: "" };
  } catch {
    return { ...empty, warning: "Could not read personal pins on this browser." };
  }
  return { ...empty, warning: "Invalid personal pins. Showing workboard defaults." };
}

export function PinProvider({ project, defaults = [], children }: { project: string; defaults?: string[]; children: ReactNode }) {
  const key = "coord.pins.v1:" + location.pathname + ":" + project;
  const [state, setState] = useState(() => read(key));
  const ids = [...new Set([...state.added, ...defaults])].filter(id => !state.removed.includes(id));
  function save(next: Changes) {
    try {
      localStorage.setItem(key, JSON.stringify(next));
      setState({ ...next, warning: "" });
    } catch {
      setState({ ...next, warning: "Pin changes only apply until you reload." });
    }
  }
  function toggle(id: string) {
    const added = state.added.filter(item => item !== id);
    const removed = state.removed.filter(item => item !== id);
    if (ids.includes(id)) removed.push(id);
    else if (!defaults.includes(id)) added.unshift(id);
    save({ added, removed });
  }
  const changed = !!(state.added.length || state.removed.length);
  return <Pins.Provider value={{ ids, toggle, reset: () => save(empty), changed, warning: state.warning }}>{children}</Pins.Provider>;
}

export const usePins = () => useContext(Pins);

export function PinButton({ id }: { id: string }) {
  const pins = usePins();
  if (!pins) return null;
  const pinned = pins.ids.includes(id);
  return (
    <Button variant="outline" size="sm" aria-pressed={pinned} onClick={() => pins.toggle(id)}>
      {pinned ? <PinOff /> : <Pin />}{pinned ? "Unpin" : "Pin to Overview"}
    </Button>
  );
}
