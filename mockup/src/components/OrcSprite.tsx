import { useEffect, useRef } from "react";
import workerSheet from "@/assets/workers/orc-hover-sprite.png";
import * as worker from "@/assets/workers/orc-hover-player.mjs";
import coordinatorSheet from "@/assets/coordinator/orc-overlord-sprite-sheet-v3.png";
import * as coordinator from "@/assets/coordinator/orc-overlord-player.mjs";

type Animation = "sleeping-worker" | "idle" | "working";

export function CoordinatorIcon({ signal }: { signal: "running" | "idle" }) {
  return (
    <span className="relative block h-12 w-14 shrink-0">
      <OrcSprite animation={signal === "running" ? "working" : "idle"} label={signal === "running" ? "Running" : "Idle"} />
    </span>
  );
}

export function OrcSprite({ label, animation }: { label: string; animation: Animation }) {
  const { columns, frameWidth, frameHeight } = animation === "sleeping-worker" ? worker : coordinator;
  const ref = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    const canvas = ref.current;
    const ctx = canvas?.getContext("2d");
    if (!canvas || !ctx) return;
    const target: HTMLElement = canvas.closest("button") ?? canvas;
    if (target === canvas) canvas.tabIndex = 0;
    const motion = window.matchMedia("(prefers-reduced-motion: reduce)");
    const sprite = new Image();
    ctx.imageSmoothingEnabled = false;

    const draw = (frame: number) => {
      if (!sprite.naturalWidth) return;
      ctx.clearRect(0, 0, frameWidth, frameHeight);
      ctx.drawImage(
        sprite,
        (frame % columns) * frameWidth,
        Math.floor(frame / columns) * frameHeight,
        frameWidth,
        frameHeight,
        0,
        0,
        frameWidth,
        frameHeight,
      );
    };
    const player = animation === "sleeping-worker"
      ? worker.createOrcHoverPlayer(draw, motion.matches)
      : coordinator.createOverlordPlayer(draw, motion.matches);
    if ("setState" in player && animation !== "sleeping-worker") player.setState(animation);
    sprite.onload = () => draw(player.getFrame());
    sprite.src = animation === "sleeping-worker" ? workerSheet : coordinatorSheet;

    let hovered = window.matchMedia("(hover: hover)").matches && target.matches(":hover");
    const update = () => player.setActive(hovered || document.activeElement === target);
    const enter = (event: PointerEvent) => {
      if (event.pointerType === "touch") return;
      hovered = true;
      update();
    };
    const leave = () => {
      hovered = false;
      update();
    };
    target.addEventListener("pointerenter", enter);
    target.addEventListener("pointerleave", leave);
    target.addEventListener("focus", update);
    target.addEventListener("blur", update);
    update();

    let visible = false;
    let raf = 0;
    let previous = 0;
    const tick = (now: number) => {
      player.advance(Math.min(now - previous, 120));
      previous = now;
      raf = requestAnimationFrame(tick);
    };
    const sync = () => {
      cancelAnimationFrame(raf);
      player.setReducedMotion(motion.matches);
      if (visible && !motion.matches) {
        previous = performance.now();
        raf = requestAnimationFrame(tick);
      }
    };
    const observer = new IntersectionObserver(([entry]) => {
      visible = entry.isIntersecting;
      sync();
    });
    observer.observe(canvas);
    motion.addEventListener("change", sync);
    return () => {
      observer.disconnect();
      cancelAnimationFrame(raf);
      sprite.onload = null;
      motion.removeEventListener("change", sync);
      target.removeEventListener("pointerenter", enter);
      target.removeEventListener("pointerleave", leave);
      target.removeEventListener("focus", update);
      target.removeEventListener("blur", update);
    };
  }, [animation, columns, frameHeight, frameWidth]);

  return (
    <canvas
      ref={ref}
      width={frameWidth}
      height={frameHeight}
      aria-label={label}
      role="img"
      className="absolute left-1/2 top-1/2 block w-[116%] max-w-none -translate-x-1/2 -translate-y-1/2 rounded-sm focus-visible:outline-2 focus-visible:outline-ring"
      style={{ imageRendering: "pixelated" }}
    />
  );
}
