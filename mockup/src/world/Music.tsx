import { useEffect, useRef, useState } from "react";
import { Volume2, VolumeX } from "lucide-react";
import morning from "./morning.mp3?inline";

function soundtrack() {
  const context = new AudioContext({ sampleRate: 32000 });
  const output = context.createGain();
  output.gain.value = 0;
  output.connect(context.destination);
  const data = atob(morning.slice(morning.indexOf(",") + 1));
  const bytes = Uint8Array.from(data, (c) => c.charCodeAt(0));
  const ready = context.decodeAudioData(bytes.buffer).then((buffer) => {
    if (context.state === "closed") return;
    const player = context.createBufferSource();
    player.buffer = buffer;
    player.loop = true;
    player.connect(output);
    player.start();
  });
  return { context, output, ready };
}

export function Music({ visible }: { visible: boolean }) {
  const sound = useRef<ReturnType<typeof soundtrack> | null>(null);
  const [volume, setVolume] = useState(35);
  const [muted, setMuted] = useState(true);
  const [failed, setFailed] = useState(false);
  useEffect(
    () => () => {
      const audio = sound.current;
      sound.current = null;
      if (audio && audio.context.state !== "closed") void audio.context.close();
    },
    [failed],
  );
  useEffect(() => {
    const audio = sound.current;
    if (!audio) return;
    audio.output.gain.setTargetAtTime(volume / 100, audio.context.currentTime, 0.04);
    const change = muted || !visible ? audio.context.suspend() : audio.context.resume();
    change.catch(() => setFailed(true));
  }, [muted, visible, volume]);
  if (failed) return <span role="status">Music unavailable</span>;
  return (
    <div className="guild-music" title="Morning in the Town Square">
      <button
        aria-label={muted ? "Unmute music" : "Mute music"}
        onClick={() => {
          try {
            if (!sound.current) {
              sound.current = soundtrack();
              sound.current.ready.catch(() => setFailed(true));
            }
            setMuted(!muted);
          } catch {
            setFailed(true);
          }
        }}
      >
        {muted ? <VolumeX /> : <Volume2 />}
      </button>
      <input
        type="range"
        aria-label="Music volume"
        value={volume}
        onChange={(e) => setVolume(e.target.valueAsNumber)}
      />
    </div>
  );
}
