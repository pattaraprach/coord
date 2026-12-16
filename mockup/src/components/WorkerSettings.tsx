import { useRef, useState } from "react";
import { RotateCcw, Upload } from "lucide-react";
import { WorkerIcon } from "./WorkerIcon";
import { Button } from "./ui/button";
import { imageTypes, setWorkerArt, useWorkerArt, type WorkerPose } from "./worker-art";

function Artwork({ pose, name }: { pose: WorkerPose; name: string }) {
  const input = useRef<HTMLInputElement>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const custom = useWorkerArt(pose);

  async function change(file: File | null) {
    setError("");
    setBusy(true);
    try {
      await setWorkerArt(pose, file);
    } catch (e) {
      setError(e instanceof Error ? e.message : "Could not change worker art.");
    } finally {
      setBusy(false);
    }
  }

  return (
    <div>
      <div className="flex items-center gap-2">
        <WorkerIcon state={pose} label={name} />
        <span className="flex-1 text-sm">{name}</span>
        <input
          type="file"
          className="hidden"
          ref={input}
          accept={imageTypes}
          aria-label={name + " worker image"}
          onChange={(e) => {
            const file = e.target.files?.[0];
            e.target.value = "";
            if (file) void change(file);
          }}
        />
        <Button
          type="button"
          variant="outline"
          size="sm"
          aria-label={"Change " + name.toLowerCase() + " worker image"}
          disabled={busy}
          onClick={() => input.current?.click()}
        >
          <Upload /> Change
        </Button>
        {custom && (
          <Button
            type="button"
            variant="ghost"
            size="icon"
            aria-label={"Reset " + name.toLowerCase() + " worker image"}
            title="Restore the orc"
            disabled={busy}
            onClick={() => void change(null)}
          >
            <RotateCcw />
          </Button>
        )}
      </div>
      {error && (
        <p role="alert" className="text-xs text-exception-ink">
          {error}
        </p>
      )}
    </div>
  );
}

export function WorkerSettings({ theme }: { theme: string }) {
  return (
    <fieldset className="min-w-0 space-y-1">
      <legend className="text-sm font-medium">Worker art</legend>
      <p className="text-xs text-muted-foreground">{theme} on this browser · PNG, WebP, GIF or JPEG up to 512 KB</p>
      <Artwork pose="running" name="Running" />
      <Artwork pose="held" name="Idle" />
    </fieldset>
  );
}
