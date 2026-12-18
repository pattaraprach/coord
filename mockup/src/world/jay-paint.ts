import { CanvasTexture, type MeshStandardMaterial } from "three";

// Coordinates follow the flat patterns in tools/jay.mjs. Linear colour, with
// headroom above the middle tone for worn edges and reflected light.
export function paintJay(material: MeshStandardMaterial) {
  const neutral = 139;
  const canvas = document.createElement("canvas");
  canvas.width = canvas.height = 512;
  const ctx = canvas.getContext("2d")!;
  let seed = 914;
  const random = () => (seed = (Math.imul(1664525, seed) + 1013904223) >>> 0) / 4294967296;
  ctx.fillStyle = "#d2d2d2";
  ctx.fillRect(0, 0, 512, 512);

  function wash(x: number, y: number, w: number, h: number, color: string) {
    ctx.save();
    ctx.translate(x, y);
    ctx.scale(w, h);
    const gradient = ctx.createRadialGradient(0, 0, 0, 0, 0, 1);
    gradient.addColorStop(0, color);
    gradient.addColorStop(1, "transparent");
    ctx.fillStyle = gradient;
    ctx.fillRect(-1, -1, 2, 2);
    ctx.restore();
  }
  function stroke(x: number, y: number, dx: number, dy: number, width: number, color: string) {
    ctx.lineWidth = width;
    ctx.strokeStyle = color;
    ctx.beginPath();
    ctx.moveTo(x, y);
    ctx.lineTo(x + dx, y + dy);
    ctx.stroke();
  }
  function grain(x: number, y: number, w: number, h: number, count: number, dx: number, dy: number, opacity: number) {
    for (let i = 0; i < count; i++) {
      const length = random();
      ctx.globalAlpha = random() * opacity;
      stroke(
        x + random() * w,
        y + random() * h,
        dx * length,
        dy * length,
        0.5 + random() * 1.2,
        random() < 0.5 ? "#262246" : "#fff9dd",
      );
    }
    ctx.globalAlpha = 1;
  }

  // A quill's barbs sweep towards the tip on both sides of its shaft.
  function feather(x: number, y: number, length: number, width: number, angle: number) {
    ctx.save();
    ctx.translate(x, y);
    ctx.rotate(angle);
    wash(length * 0.75, 0, length * 0.46, width * 0.58, "#fff9dd83");
    stroke(0, 0, length * 0.86, 0, 1.6, "#35458026");
    stroke(0, -1, length * 0.9, 0, 1, "#ffffffbb");
    for (let i = 0; i < length; i++) {
      const t = random();
      const dy = (i % 2 ? 1 : -1) * width * (0.25 + 0.25 * random()) * Math.sin(Math.PI * (t * 0.8 + 0.2));
      stroke(t * length * 0.79, 0, Math.abs(dy) * 1.4, dy, 0.7 + random(), random() < 0.51 ? "#25347524" : "#fff9da92");
    }
    ctx.restore();
  }

  grain(19, 62, 210, 212, 1600, 11, -9, 0.115);
  ctx.globalAlpha = 0.7;
  feather(53, 127, 117, 26, -0.96);
  feather(87, 106, 124, 30, -0.82);
  feather(157, 163, 104, 29, 1.26);
  ctx.globalAlpha = 1;
  wash(101, 163, 48, 34, "#3d253d90");
  wash(92, 194, 35, 26, "#7e45413d");
  wash(123, 207, 55, 35, "#ffddac65");
  wash(136, 290, 95, 51, "#39234183");
  wash(147, 131, 31, 47, "#35265160");
  for (let row = 0; row < 5; row++) {
    const y = 29.5 + row * 41;
    feather(264, y, 94, 36, 0);
    feather(344, y, 39, 34, 0);
    feather(443, y, 60, 30, 0);
    wash(351, y, 13, 28, "#3d315269");
    wash(338, y, 11, 19, "#fff2be9e");
    wash(290, y - 8, 28, 17, "#c2edff99");
    wash(422, y, 21, 33, "#241c4382");
    wash(453, y, 12, 32, "#201736a2");
    wash(330, y + 20, 88, 9, "#15225874");
  }
  wash(271, 93, 64, 138, "#24285373");
  for (const y of [249, 281]) feather(266, y, 205, 30, 0);
  wash(272, 266, 88, 51, "#17122d9e");

  // Tanned leather, with a lighter thread over a recessed seam.
  grain(4, 331, 293, 172, 6000, 3, 1.5, 0.24);
  grain(5, 336, 290, 155, 1300, 2, 10, 0.11);
  wash(79, 388, 77, 66, "#3a1816b0");
  wash(103, 445, 40, 52, "#241329ab");
  wash(189, 396, 65, 12, "#381724d4");
  wash(190, 350, 52, 34, "#ffedbcaf");
  wash(272, 327, 27, 37, "#34172288");
  grain(310, 328, 176, 77, 1000, 17, -1, 0.24);
  for (const x of [321, 371, 425, 462, 482]) {
    wash(x - 4, 367, 10, 52, "#231a4394");
    stroke(x, 333, 0, 68, 4, "#fff9e9d9");
  }
  grain(309, 418, 163, 32, 540, 25, 1, 0.28);
  grain(325, 461, 177, 45, 2100, 3, 3, 0.2);
  grain(325, 461, 177, 45, 2100, 3, -3, 0.17);
  ctx.fillStyle = "#d2d2d2";
  ctx.fillRect(178, 458, 44, 44);
  ctx.fillStyle = `rgba(0,0,0,${1 - neutral / 210})`;
  ctx.fillRect(0, 0, 512, 512);
  function stitch(x: number, y: number, dx: number, dy: number) {
    stroke(x, y, dx, dy, 3.7, "#47201cbe");
    ctx.setLineDash([4.5, 3.8]);
    stroke(x, y, dx, dy, 2.2, "#fff2ce");
    ctx.setLineDash([]);
  }
  stitch(260, 338, 0, 152);
  stitch(285, 338, 0, 152);
  stitch(148, 349, 0, 34);
  stitch(148, 384, 84, 0);
  stitch(232, 349, 0, 34);
  stitch(13, 494, 99, -27);
  stroke(149, 345, 82, 0, 2.2, "#fff2c6ba");
  stroke(264, 333, 0, 69, 3, "#ffda9470");
  for (const x of [321, 371, 425, 462, 482]) stroke(x, 338, 0, 55, 1.7, "#fffbe5c2");

  material.map = new CanvasTexture(canvas);
  material.map.flipY = false;
  material.color.multiplyScalar(255 / neutral);
}
