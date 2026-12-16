import { Check, Palette } from "lucide-react";
import { useState } from "react";
import { DetailDialog } from "@/components/DetailDialog";
import { selectWorkerTheme } from "@/components/worker-art";
import { WorkerSettings } from "@/components/WorkerSettings";
import { Button } from "@/components/ui/button";
import fraunces from "@fontsource/fraunces/LICENSE?raw";
import lilita from "@fontsource/lilita-one/LICENSE?raw";
import pixelify from "@fontsource/pixelify-sans/LICENSE?raw";
import "./skins.css";

const themes = ["Studio", "Midnight", "Arcade", "Tavern", "Pixel", "Paper", "Blueprint", "Glass", "Brutalist", "Zen"];
const preference = "coord.appearance.theme";

function apply(id: string) {
  document.documentElement.dataset.theme = id;
  selectWorkerTheme(id);
  const background = getComputedStyle(document.documentElement).getPropertyValue("--background").trim();
  document.querySelector('meta[name="theme-color"]')?.setAttribute("content", background);
}

export function restoreTheme() {
  let saved;
  try {
    saved = localStorage.getItem(preference);
  } catch {
    saved = null;
  }
  apply(themes.find(name => name.toLowerCase() === saved)?.toLowerCase() ?? "studio");
}

export function Appearance() {
  const [current, select] = useState(document.documentElement.dataset.theme);
  const [temporary, setTemporary] = useState(false);

  function choose(id: string) {
    apply(id);
    select(id);
    try {
      localStorage.setItem(preference, id);
      setTemporary(false);
    } catch {
      setTemporary(true);
    }
  }

  return (
    <DetailDialog
      title="Appearance"
      trigger={
        <Button variant="outline" size="sm" aria-label="Appearance" title="Appearance">
          <Palette /><span className="hidden lg:inline">Appearance</span>
        </Button>
      }
      className="sm:max-w-3xl"
    >
      <div className="space-y-5 p-1">
        <div className="grid grid-cols-2 gap-3 sm:grid-cols-5" aria-label="Themes" role="group">
          {themes.map(name => {
            const id = name.toLowerCase();
            return (
              <button key={id} data-pick-theme={id} aria-pressed={id === current}
                className="skin-choice min-w-0 cursor-pointer rounded-lg p-1 text-left" onClick={() => choose(id)}>
                <span className="skin-scene" data-theme={id} aria-hidden>
                  <span className="skin-rail"><i /><i /><i /></span>
                  <span className="skin-sheet"><b>Aa</b><i /><i /></span>
                </span>
                <span className="mt-1.5 flex items-center justify-between px-1 text-[13px] font-medium">
                  {name}{id === current && <Check size={16}/>}
                </span>
              </button>
            );
          })}
        </div>
        {temporary && <p role="status">This browser can’t save your theme. It will reset on reload.</p>}
        <div className="border-t pt-4"><WorkerSettings theme={themes.find(name => name.toLowerCase() === current) ?? themes[0]} /></div>
        <DetailDialog title="Font licenses" trigger={<button className="text-xs text-muted-foreground underline">Font licenses</button>}>
          <pre className="whitespace-pre-wrap text-xs">{[fraunces, lilita, pixelify].join("\n\n")}</pre>
        </DetailDialog>
      </div>
    </DetailDialog>
  );
}
