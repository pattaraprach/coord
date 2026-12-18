import { GLTFLoader } from "three/addons/loaders/GLTFLoader.js";

export async function loadModel(model: string) {
  const binary = atob(model);
  const bytes = Uint8Array.from(binary, (c) => c.charCodeAt(0));
  const stream = new Blob([bytes]).stream().pipeThrough(new DecompressionStream("gzip"));
  const buffer = await new Response(stream).arrayBuffer();
  return new GLTFLoader().parseAsync(buffer, "");
}
