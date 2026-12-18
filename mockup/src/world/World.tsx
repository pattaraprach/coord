import { Component, Suspense, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import {
  Feather,
  Hammer,
  Layers,
  Palette,
  Moon,
  Pause,
  Play,
  ScrollText,
  Sun,
} from "lucide-react";
import { createRoot, type Root } from "react-dom/client";
import { useMediaQuery } from "../lib/use-media-query";
import { guild, station } from "./guild";
import { motionFor, skyAt, type Artisan } from "./state";
import { Music } from "./Music";
import Stage from "./Stage";

class Graphics extends Component<{ children: ReactNode; empty: boolean }> {
  state = { failed: false };
  static getDerivedStateFromError() {
    return { failed: true };
  }
  render() {
    return this.state.failed ? (
      <p className="guild-fallback" role="status">
        3D unavailable · {this.props.empty ? "No artisans reporting yet" : "Select a name for worker details"}
      </p>
    ) : (
      this.props.children
    );
  }
}

type Workshop = {
  workers: Artisan[];
  swallowSeq?: number;
  openRoster: (key: string | undefined, paused: boolean) => void;
  syncCast: (cast: Record<string, string>) => void;
  truncated: boolean;
  openReports: () => void;
  appearance: () => void;
  covered: boolean;
};
let root: Root | undefined;

export function update(element: HTMLElement, workshop: Workshop | null) {
  if (!workshop) {
    root?.unmount();
    root = undefined;
    return;
  }
  root ??= createRoot(element);
  root.render(<World {...workshop} />);
}

function localSky(): keyof typeof guild.skies {
  return skyAt(new Date().getHours());
}

function SkyArt() {
  return (
    <>
      <img className="guild-sky" src={guild.skies.sunrise.image} alt="" />
      <img className="guild-sky" src={guild.skies.twilight.image} alt="" />
    </>
  );
}

function Scenery() {
  return (
    <div className="guild-scenery" aria-hidden="true">
      <SkyArt />
      <div className="guild-upper-sky" />
      {guild.skyDetails.map(({ name, x, y, width, height }) => (
        <div
          key={name}
          className={`guild-detail ${name}`}
          style={{
            left: (x / 1671) * 100 + "%",
            top: (y / 941) * 100 + "%",
            width: (width / 1671) * 100 + "%",
            height: (height / 941) * 100 + "%",
          }}
        >
          <div className="guild-wind">
            <div
              style={{
                position: "absolute",
                left: (-x / width) * 100 + "%",
                top: (-y / height) * 100 + "%",
                width: (1671 / width) * 100 + "%",
                height: (941 / height) * 100 + "%",
              }}
            >
              <SkyArt />
            </div>
          </div>
        </div>
      ))}
      <div className="guild-sun">
        <div className="guild-sunlight" />
      </div>
      <div className="guild-sky-window">
        <img src={guild.cloud} alt="" />
      </div>
      <div className="guild-sky-window far">
        <img src={guild.cloud} alt="" />
      </div>
      <div className="guild-nap">
        <img src={guild.sleeper} alt="" />
        <span>z</span>
        <span>Z</span>
        <span>Z</span>
      </div>
      <div className="guild-falls" />
      <div className="guild-falls small" />
      {guild.lanterns.map(([left, top]) => (
        <i key={left} className="guild-lantern" style={{ left, top }} />
      ))}
      <div className="guild-stars">
        {guild.stars.map(([left, top], i) => (
          <i key={left} style={{ left, top, animationDelay: -i * 1.73 + "s" }} />
        ))}
      </div>
    </div>
  );
}

// Patrol is a visual loop. Time spent in a sheet pauses the route, while
// the other workers' tired/sleeping thresholds still follow real idle time.
function usePatrolStart(eagle: Artisan | undefined, visible: boolean, now: number) {
  const since = eagle?.idleSince;
  const [clock, setClock] = useState({ since, start: since, frozen: visible ? null : now });
  if (clock.since !== since) {
    setClock({ since, start: since, frozen: visible ? null : now });
  } else if (!visible && clock.frozen === null) {
    setClock({ ...clock, frozen: now });
  } else if (visible && clock.frozen !== null) {
    const start = clock.start == null ? clock.start : clock.start + now - clock.frozen;
    setClock({ since, start, frozen: null });
  }
  return clock;
}

function World({
  workers: described,
  swallowSeq,
  openRoster,
  syncCast,
  truncated,
  openReports,
  appearance,
  covered,
}: Workshop) {
  const [local, setLocal] = useState(localSky);
  const [mode, setMode] = useState("auto");
  const sky = mode === "auto" ? local : mode === "twilight" ? "twilight" : "sunrise";
  const [paused, setPaused] = useState(false);
  const reduce = useMediaQuery("(prefers-reduced-motion: reduce)");
  const narrow = useMediaQuery("(max-width: 700px)");
  const portrait = useMediaQuery("(max-aspect-ratio: 4/5)");
  const [visible, setVisible] = useState(!document.hidden);
  const eagleButton = useRef<HTMLButtonElement>(null);
  const view = useRef<HTMLDivElement>(null);
  useEffect(() => {
    let inView = true;
    function update() {
      setVisible(inView && !document.hidden);
      setLocal(localSky());
    }
    const clock = window.setInterval(() => setLocal(localSky()), 15000);
    const observer = new IntersectionObserver(([entry]) => {
      inView = entry.isIntersecting;
      update();
    });
    observer.observe(view.current!);
    document.addEventListener("visibilitychange", update);
    return () => {
      clearInterval(clock);
      observer.disconnect();
      document.removeEventListener("visibilitychange", update);
    };
  }, []);
  const showing = visible && !covered;
  const motionEnabled = !reduce && !paused;
  const animate = showing && motionEnabled;
  const selected = described.slice(0, guild.birds.length);
  const [order, setOrder] = useState<string[]>([]);
  const slots = order.slice(0, selected.length).map((key) => selected.find((worker) => worker.key === key));
  const arrivals = selected.filter((worker) => !slots.includes(worker));
  const workers = selected.map((_, index) => slots[index] ?? arrivals.shift()!);
  if (workers.length !== order.length || workers.some((worker, i) => worker.key !== order[i])) {
    setOrder(workers.map((worker) => worker.key));
  }
  const [, tick] = useState(0);
  const now = Date.now();
  const patrol = usePatrolStart(workers[2], showing, now);
  const seats = workers.map((worker, index) => {
    const bird = guild.birds[index];
    const pacing = bird === "Eagle";
    const actor = pacing ? { ...worker, idleSince: patrol.start ?? null } : worker;
    return {
      id: worker.key,
      bird,
      ...motionFor(actor, pacing ? patrol.frozen ?? now : now, motionEnabled, bird),
      ...station(index, workers.length, narrow, portrait),
    };
  });
  useLayoutEffect(() => {
    syncCast(Object.fromEntries(order.map((key, index) => [key, guild.birds[index]])));
  }, [order, syncCast]);
  const showRoster = (key?: string) => openRoster(key, paused);
  const next = Math.min(...seats.map((seat) => seat.next));
  useEffect(() => {
    if (!animate || !Number.isFinite(next)) return;
    const timeout = window.setTimeout(() => tick((value) => value + 1), Math.max(0, next - Date.now()));
    return () => clearTimeout(timeout);
  }, [next, animate]);
  const SkyIcon = sky === "sunrise" ? Sun : Moon;
  return (
    <article className="guild">
      <div
        ref={view}
        className="guild-frame"
        data-sky={sky}
        data-moving={animate}
        data-motion-enabled={motionEnabled}
        onPointerMove={(event) => {
          if (!animate || event.pointerType !== "mouse") return;
          const rect = event.currentTarget.getBoundingClientRect();
          event.currentTarget.style.setProperty("--pan", ((event.clientX - rect.left) / rect.width - 0.5) * 12 + "px");
        }}
        onPointerLeave={(e) => e.currentTarget.style.removeProperty("--pan")}
      >
        <Scenery />
        <div className="guild-title" role="img" aria-label="The Sky Guild">
          <img src={guild.skies.sunrise.image} alt="" />
        </div>
        <div className="guild-canvas">
          <Graphics empty={workers.length === 0}>
            <Suspense
              fallback={
                <p role="status" className="guild-fallback">
                  Preparing the workshop…
                </p>
              }
            >
              <Stage
                eagleButton={eagleButton}
                seats={seats}
                sky={sky}
                visible={showing}
                animate={motionEnabled}
                swallowSeq={swallowSeq}
              />
            </Suspense>
          </Graphics>
        </div>

        {workers.length === 3 && (
          <>
            <div className="guild-foreground" aria-hidden="true" style={{ clipPath: guild.quill }}>
              <SkyArt />
            </div>
            <div className="guild-foreground" aria-hidden="true" style={{ clipPath: guild.bookCrate }}>
              <SkyArt />
              <i className="guild-lantern" style={{ left: guild.crateLamp[0], top: guild.crateLamp[1] }} />
            </div>
          </>
        )}
        {!workers.length && (
          <p role="status" className="guild-empty">
            No artisans reporting yet
          </p>
        )}
        {workers.map((worker, i) => {
          const seat = seats[i];
          const Icon = [Hammer, ScrollText, Feather][i % 3];
          const label =
            worker.state === "working" && worker.role === "checker"
              ? "Checking"
              : seat.pose[0].toUpperCase() + seat.pose.slice(1);
          return (
            <button
              key={seat.id}
              ref={seat.bird === "Eagle" ? eagleButton : undefined}
              className="guild-worker"
              data-pose={seat.pose}
              data-motion={seat.motion}
              title={worker.activity}
              aria-haspopup="dialog"
              onClick={() => showRoster(worker.key)}
              aria-label={worker.name + " · " + label}
              style={{
                left: seat.x * 100 + "%",
                top: seat.y * 100 + "%",
                height: seat.scale * (seat.bird === "Eagle" ? 276 : 285) + "%",
                translate: seat.bird === "Jay" ? -20 * seat.scale + "dvh" : undefined,
              }}
            >
              <span className="guild-tag">
                <Icon />
                <b>{worker.name}</b>
                {(!motionEnabled || seat.pose !== "working") && <span>· {label}</span>}
                <i aria-hidden="true" />
              </span>
            </button>
          );
        })}
      </div>
      <button className="guild-reports" onClick={openReports} aria-haspopup="dialog">
        <Layers />
        Reports
      </button>
      <button
        className="guild-appearance"
        aria-label="Appearance"
        title="Appearance"
        onClick={appearance}
        aria-haspopup="dialog"
      >
        <Palette />
        <span>Appearance</span>
      </button>
      <div className="guild-tools">
        <label title="Auto uses local time, sunrise at 06:00 and twilight at 18:00">
          <SkyIcon />
          <select aria-label="World theme" value={mode} onChange={(e) => setMode(e.target.value)}>
            <option value="auto">Auto · {local === "sunrise" ? "Day" : "Night"}</option>
            <option value="sunrise">Sunrise</option>
            <option value="twilight">Twilight</option>
          </select>
        </label>
        <Music visible={showing} />
        {reduce ? (
          <span>Reduced motion</span>
        ) : (
          <button onClick={() => setPaused(!paused)}>
            {paused ? <Play /> : <Pause />}
            {paused ? "Animate" : "Static"}
          </button>
        )}
        <div className="guild-count">
          {!!described.length && (
            <button aria-haspopup="dialog" onClick={() => showRoster()}>
              {described.length === 1 ? "Workshop roster" : (truncated ? "" : "All ") + described.length + " artisans"}
            </button>
          )}
        </div>
      </div>
    </article>
  );
}
