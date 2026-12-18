import { DataTexture, LinearFilter, LinearMipmapLinearFilter, Mesh, MeshStandardMaterial, RepeatWrapping } from "three";
import { paintJay } from "./jay-paint";

async function surface(mesh: Mesh) {
  const name = mesh.name;
  const wood = name === "Desk";
  const eagle = name === "Eagle";
  const size = 384;
  const width = eagle ? size * 2 : size;
  const pixels = new Uint8Array(width * size * 4);
  let seed = 217;
  function noise() {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    return seed / 4294967296 - 0.5;
  }
  for (let i = 0; i < size * size; i++) {
    const u = (i % size) / size;
    const v = Math.floor(i / size) / size;
    const x = 750 * u,
      y = (eagle ? 750 : 724) * v;
    const spot = (cx: number, cy: number, w: number, h: number) =>
      Math.max(0, 1 - ((x - cx) / w) ** 2 - ((y - cy) / h) ** 2) ** 2;
    const brush = Math.sin(x * 0.122 + 1.9 * Math.sin(y * 0.067)) * Math.sin(y * 0.34 + Math.sin(x * 0.09));
    let light = 0.949 + 0.038 * brush + 0.081 * noise();
    if (wood) {
      const wave = 3.1 * Math.sin(u * 12.566 + Math.sin(v * 31.416)) + 2.2 * Math.sin(v * 50.265 + Math.sin(u * 6.283));
      light = 0.89 + 0.05 * Math.sin(v * 188.5 + wave) + 0.048 * Math.sin(v * 458.7 + wave * 2) + 0.13 * noise();
      light -= 0.43 * spot(263, 432, 172, 243) + 0.47 * spot(675, 357, 105, 213);
    } else if (eagle) {
      light -= 0.4 * spot(425, 119, 58, 46) + 0.37 * spot(467, 174, 77, 48);
      light -= 0.38 * spot(321, 340, 136, 48) + 0.38 * spot(531, 301, 107, 44);
      light -= 0.28 * spot(472, 386, 56, 124) + 0.225 * spot(427, 282, 56, 75);
      light -= 0.28 * spot(342, 496, 97, 76) + 0.46 * spot(399, 543, 89, 144);
      light -= 0.25 * spot(344, 617, 101, 70) + 0.28 * spot(468, 609, 70, 79);
      light -= 0.28 * spot(352, 245, 87, 39);
    } else {
      light -= 0.425 * spot(298, 175, 60, 64) + 0.45 * spot(381, 168, 43, 62);
      light -= 0.26 * spot(332, 239, 31, 35) + 0.29 * spot(293, 253, 69, 28);
      light -= 0.31 * spot(186, 308, 86, 37) + 0.26 * spot(155, 461, 101, 115);
      light -= 0.28 * spot(301, 399, 65, 32) + 0.24 * spot(344, 468, 124, 83);
      light -= 0.23 * spot(221, 108, 71, 35);
    }
    const shade = Math.min(1, Math.max(0.23, light));
    pixels.set(
      [255 * shade, 255 * shade ** 1.09, 255 * shade ** 1.13, 255],
      (Math.floor(i / size) * width + (i % size)) * 4,
    );
  }
  if (eagle) {
    const crest = new Image();
    crest.src = mesh.userData.cloakPrint;
    await crest.decode();
    const canvas = document.createElement("canvas");
    canvas.width = canvas.height = size;
    const ctx = canvas.getContext("2d")!;
    const w = size * 0.69;
    ctx.drawImage(crest, (size - w) / 2, size * 0.454, w, (w * crest.height) / crest.width);
    const print = ctx.getImageData(0, 0, size, size).data;
    const { color, uv } = mesh.geometry.attributes;
    for (let i = 0; i < uv.count; i++) {
      if (uv.getX(i) > 0.5) color.setXYZ(i, 1, 1, 1);
    }
    const cloth = [0.018, 0.067, 0.112];
    for (let y = 0; y < size; y++) {
      for (let x = 0; x < size; x++) {
        const src = 4 * (y * size + x);
        const dst = 4 * (y * width + size + x);
        const ink = print[src + 3] / 255;
        const weave = 0.91 + noise() * 0.11 + 0.034 * Math.sin(x * 0.35 + y * 0.1);
        for (let c = 0; c < 3; c++) {
          const dye = (print[src + c] / 255) ** 2.2;
          pixels[dst + c] = Math.round(255 * weave * (cloth[c] * (1 - ink) + dye * ink));
        }
        pixels[dst + 3] = 255;
      }
    }
  }
  const texture = new DataTexture(pixels, width, size);
  texture.generateMipmaps = true;
  texture.minFilter = LinearMipmapLinearFilter;
  texture.magFilter = LinearFilter;
  texture.wrapS = texture.wrapT = RepeatWrapping;
  texture.needsUpdate = true;
  return texture;
}

export async function applySurfaces(...meshes: Mesh[]) {
  for (const mesh of meshes) {
    const material = (mesh.material as MeshStandardMaterial).clone();
    if (mesh.name === "Jay") paintJay(material);
    else material.map = await surface(mesh);
    mesh.material = material;
  }
}
