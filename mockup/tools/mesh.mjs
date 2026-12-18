import { Vector3 } from "three";

export function meshTools(vertex, indices) {
  function face(bone, color, ...pts) {
    const ids = pts.map((p) => vertex(bone, color, p));
    for (let i = 2; i < ids.length; i++) indices.push(ids[0], ids[i - 1], ids[i]);
  }
  function band(bone, palette, a, b, closed = true) {
    for (let i = 0; i < a.length - (closed ? 0 : 1); i++) {
      const j = (i + 1) % a.length;
      face(bone, Array.isArray(palette) ? palette[i % palette.length] : palette, a[i], a[j], b[j], b[i]);
    }
  }
  function loft(bone, palette, rings) {
    face(bone, palette[0], ...rings[0].slice().reverse());
    for (let i = 1; i < rings.length; i++) band(bone, palette[i - 1], rings[i - 1], rings[i]);
    face(bone, palette.at(-1), ...rings.at(-1));
  }
  function loop(n, fn) {
    return Array.from({ length: n }, (_, i) => fn(Math.cos((i * 2 * Math.PI) / n), Math.sin((i * 2 * Math.PI) / n), i));
  }
  function rod(bone, tint, a, b, r, s = r, n = 6) {
    const axis = new Vector3(...b).sub(new Vector3(...a)).normalize();
    const side = new Vector3(Math.abs(axis.y) > 0.9 ? 1 : 0, Math.abs(axis.y) > 0.9 ? 0 : 1, 0).cross(axis).normalize();
    const up = axis.clone().cross(side);
    const ring = (p, w) =>
      loop(n, (u, v) =>
        new Vector3(...p)
          .addScaledVector(side, w * u)
          .addScaledVector(up, w * v)
          .toArray(),
      );
    loft(bone, [tint], [ring(a, r), ring(b, s)]);
  }
  return { face, band, loft, loop, rod };
}
