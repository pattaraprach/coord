import { type Group, Mesh, SkinnedMesh } from "three";
import { clone } from "three/addons/utils/SkeletonUtils.js";
import { GLTFLoader } from "three/addons/loaders/GLTFLoader.js";

export async function loadModel(model: string) {
  const binary = atob(model);
  const bytes = Uint8Array.from(binary, (c) => c.charCodeAt(0));
  const stream = new Blob([bytes]).stream().pipeThrough(new DecompressionStream("gzip"));
  const buffer = await new Response(stream).arrayBuffer();
  return new GLTFLoader().parseAsync(buffer, "");
}

export function cloneStation(scene: Group, bird: string) {
  const copy = clone(scene);
  for (const child of [...copy.children]) {
    if (!(child instanceof Mesh)) continue;
    const owner = child instanceof SkinnedMesh ? child.name : child.name === "Bench" ? "Jay" : "Owl";
    if (owner !== bird) {
      copy.remove(child);
      continue;
    }
    child.castShadow = true;
    child.receiveShadow = bird !== "Jay";
  }
  return copy;
}
