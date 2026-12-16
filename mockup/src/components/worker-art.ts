import { useSyncExternalStore } from "react";

export type WorkerPose = "running" | "held";
type Art = { image: string; still: string };

let theme = "";
const key = (pose: WorkerPose) => "coord.worker-art." + theme + "." + pose;
const signatures = {
  "image/gif": "R0lGOD",
  "image/jpeg": "/9j/",
  "image/png": "iVBORw0KGgo",
  "image/webp": "UklGR",
};
export const imageTypes = Object.keys(signatures).join(",");
const raster = (value: unknown): value is string =>
  typeof value === "string" &&
  value.length <= 700_000 &&
  Object.entries(signatures).some(([type, signature]) => value.startsWith("data:" + type + ";base64," + signature));

function read(pose: WorkerPose): Art | null {
  try {
    const art = JSON.parse(localStorage.getItem(key(pose)) ?? "null");
    return raster(art?.image) && raster(art?.still) ? art : null;
  } catch {
    return null;
  }
}

const current = { running: read("running"), held: read("held") };
const listeners = new Set<() => void>();
function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function selectWorkerTheme(id: string) {
  theme = id;
  current.running = read("running");
  current.held = read("held");
  listeners.forEach(listener => listener());
}

if (typeof window !== "undefined")
  window.addEventListener("storage", (event) => {
    for (const pose of ["running", "held"] as const) {
      if (event.key === null || event.key === key(pose)) {
        current[pose] = read(pose);
        listeners.forEach((listener) => listener());
      }
    }
  });

export function useWorkerArt(pose: WorkerPose | "silent") {
  return useSyncExternalStore(subscribe, () => (pose === "silent" ? null : current[pose]));
}

async function prepare(file: File): Promise<Art> {
  if (!Object.hasOwn(signatures, file.type) || file.size > 512 * 1024) {
    throw Error("Choose a PNG, GIF, JPEG or WebP up to 512 KB.");
  }
  const image = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => (raster(reader.result) ? resolve(reader.result) : reject(Error("Choose a valid image.")));
    reader.onerror = () => reject(Error("Could not read the file."));
    reader.readAsDataURL(file);
  });
  const source = new Image();
  source.src = image;
  await source.decode().catch(() => {
    throw Error("Could not open this image.");
  });
  const scale = Math.min(1, 128 / Math.max(source.naturalWidth, source.naturalHeight));
  const canvas = document.createElement("canvas");
  canvas.width = Math.max(1, Math.round(source.naturalWidth * scale));
  canvas.height = Math.max(1, Math.round(source.naturalHeight * scale));
  const context = canvas.getContext("2d");
  if (!context) throw Error("Could not make a reduced-motion preview.");
  context.drawImage(source, 0, 0, canvas.width, canvas.height);
  return { image, still: canvas.toDataURL("image/png") };
}

export async function setWorkerArt(pose: WorkerPose, file: File | null) {
  const dest = key(pose);
  const art = file && (await prepare(file));
  try {
    if (art) localStorage.setItem(dest, JSON.stringify(art));
    else localStorage.removeItem(dest);
  } catch {
    throw Error("Could not save worker art. Check browser storage.");
  }
  if (dest !== key(pose)) return;
  current[pose] = art;
  listeners.forEach((listener) => listener());
}
