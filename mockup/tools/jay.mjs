import { Color, Vector3 } from "three";

const snow = 0xfff8ee,
  frost = 0xe3e3ee,
  ice = 0xbac7e1,
  cloud = 0x959fc3;
const royal = 0x416ce0,
  sky = 0x658ffc,
  cornflower = 0x89acff,
  cobalt = 0x3459bb;
const marine = 0x223e87,
  midnight = 0x1a2b56,
  ink = 0x191b2c,
  coal = 0x363746;
const hide = 0x885435,
  saddle = 0xa8693b,
  tan = 0xca8950,
  shade = 0x583121,
  seam = 0x693d23;
const gold = 0xefad4d,
  brass = 0xb67532,
  light = 0xffda81;
const flip = (side, [x, y, z]) => [side * x, y, z];
const mix = (a, b, t) => a.map((n, i) => n + (b[i] - n) * t);

export function makeJay({ root, chest, head, eyes, wings, wrist, bones, positions, indices, colors, joints, weights, uv }) {
  const lookup = new Map();
  const detail = new WeakMap();
  function mapped(point, u, v) {
    detail.set(point, [u, v]);
    return point;
  }
  function texel(joint, color, point, mappedFace) {
    const [x, y, z] = point;
    if ([gold, brass, light].includes(color) || joint === eyes) return [200, 480];
    if (mappedFace) return detail.get(point);
    // Invert the head draft before skinning so brushwork follows the cheek and crest.
    if (joint === head) return [222 + 117 * x - 195 * z, 551 + 56 * x + 33 * z - 218 * y];
    if (joint === wrist) {
      const along = (y - 1.574) * 0.88 + (z - 1.188) * 0.47;
      const across = (z - 1.188) * 0.88 - (y - 1.574) * 0.47;
      if ([hide, shade, saddle, tan].includes(color)) return [455 + along * 165, 433 + across * 144];
      return [400 + across * 260, 367 + along * 238];
    }
    if (joint === chest && [seam, hide, shade, saddle, tan, 0x915938, 0x774127].includes(color))
      return [13 + Math.atan2(Math.abs(x), z + 0.03) * 48, 503 - (y - 0.45) * 182];
    return [407 - z * 61, 493 - (y - 0.5) * 23];
  }
  function vertex(joint, color, point, mappedFace) {
    const bone = bones.indexOf(joint);
    const [u, v] = texel(joint, color, point, mappedFace);
    const key = [bone, color, ...point, u, v].join();
    if (lookup.has(key)) return lookup.get(key);
    const id = positions.length / 3;
    uv.push(u / 512, v / 512);
    let [x, y, z] = point;
    if (joint === wings[0]) {
      z += 0.255;
      y += 0.072 * Math.min(1, Math.max(0, (z - 0.5) * 3.5));
    }
    if (joint === wings[1]) {
      const elbow = Math.min(1, Math.max(0, (0.72 - z) * 3));
      y += 0.163;
      z += 0.113 + 0.124 * elbow;
    }
    const contact = joint === chest ? 0.27 * Math.exp(-(((y - 1.29) / 0.14) ** 2)) : 0;
    const value = 1.01 + 0.085 * y - contact - 0.11 * Math.max(0, -z);
    const ambient = joint === head || joint === eyes ? 0.002 : 0.012;
    const c = new Color(color);
    colors.push(
      ...[c.r * value + ambient, c.g * value + ambient * 0.83, c.b * (value + 0.055) + ambient * 0.78].map((n) =>
        Math.min(255, Math.round(255 * n)),
      ),
    );
    const reach = wings.includes(joint) ? Math.min(1, Math.max(0, (z - 0.32) / 0.56)) : 0;
    const step = joint === wrist ? 0 : 0.235 * (1 - reach);
    positions.push(x, y, z + step);
    const fold =
      joint === head
        ? Math.min(1, Math.max(0, (1.66 - y) / 0.28))
        : wings.includes(joint)
          ? Math.min(0.95, Math.max(0, (0.555 - z) * 1.68))
          : 0;
    joints.push(fold === 1 ? 0 : bone, fold ? bones.indexOf(chest) : 0, 0, 0);
    weights.push(1 - fold, fold, 0, 0);
    lookup.set(key, id);
    return id;
  }
  function face(bone, color, ...points) {
    const mappedFace = points.every((p) => detail.has(p));
    const ids = points.map((p) => vertex(bone, color, p, mappedFace));
    for (let i = 2; i < ids.length; i++) if (new Set([ids[0], ids[i - 1], ids[i]]).size === 3) indices.push(ids[0], ids[i - 1], ids[i]);
  }
  function join(bone, palette, a, b, closed = true) {
    for (let i = 0; i < a.length - (closed ? 0 : 1); i++) {
      const next = (i + 1) % a.length;
      face(bone, Array.isArray(palette) ? palette[i % palette.length] : palette, a[i], a[next], b[next], b[i]);
    }
  }
  function sections(bone, rows, paint, cap = true) {
    for (let i = 1; i < rows.length; i++) join(bone, paint[i - 1], rows[i - 1], rows[i]);
    if (cap) {
      face(bone, Array.isArray(paint[0]) ? paint[0][0] : paint[0], ...rows[0].slice().reverse());
      face(bone, Array.isArray(paint.at(-1)) ? paint.at(-1)[0] : paint.at(-1), ...rows.at(-1));
    }
  }
  function loft(bone, profiles, paint, n = 10) {
    const rings = profiles.map(([x, y, z, w, d, slope = 0]) =>
      Array.from({ length: n }, (_, i) => {
        const a = (2 * Math.PI * i) / n;
        return [x + w * Math.sin(a), y + slope * Math.cos(a), z + d * Math.cos(a)];
      }),
    );
    sections(bone, rings, paint);
  }
  function shaft(bone, origin, end, profile, paint, n = 8) {
    const axis = new Vector3(...end).sub(new Vector3(...origin)).normalize();
    const across = new Vector3(Math.abs(axis.x) > 0.9 ? 0 : 1, Math.abs(axis.x) > 0.9 ? 1 : 0, 0).cross(axis).normalize();
    const up = axis.clone().cross(across);
    const rows = profile.map(([t, w, h = w]) =>
      Array.from({ length: n }, (_, i) => {
        const a = ((i + 0.5) * Math.PI * 2) / n;
        return new Vector3(...mix(origin, end, t))
          .addScaledVector(across, w * Math.cos(a))
          .addScaledVector(up, h * Math.sin(a))
          .toArray();
      }),
    );
    sections(bone, rows, paint);
  }

  // Draft the half-head from the workshop view. The third coordinate sets
  // the transverse distance from the sagittal plane, in model units.
  for (const side of [-1, 1]) {
    function p(u, v, width = 0) {
      const z = (407 + 117 * width - u) / 195;
      return [width * side, (616 + 56 * width + 33 * z - v) / 218, z];
    }
    const tip = side > 0 ? p(365, 78, 0.218) : p(345, 141, 0.155),
      spur = side > 0 ? p(377, 115, 0.259) : p(364, 151, 0.183),
      fore = p(316, 88, 0.008);
    const a = p(231, 235),
      b = p(218, 205),
      c = p(247, 173),
      d = p(278, 143),
      e = p(276, 148, 0.128);
    const f = p(265, 203, 0.164),
      g = p(307, 184, 0.265),
      h = p(336, 185, 0.322);
    const high = p(318, 142, 0.199),
      cut = p(354, 131, 0.252),
      crest = p(366, 149, 0.275);
    const behind = p(365, 199, 0.36),
      stripe = p(342, 208, 0.354);
    const temple = p(357, 223, 0.361),
      ear = p(368, 219, 0.401);
    const sideBurn = p(344, 289, 0.291),
      nape = p(353, 289, 0.327);
    const cheek = p(322, 211, 0.315),
      hinge = p(259, 246, 0.122),
      brow = p(247, 237, 0.088);
    const throat = p(277, 308, 0.148),
      jaw = p(269, 264, 0.139),
      chin = p(255, 286);
    const neck = p(312, 370, 0.222),
      back = p(388, 336, 0.285),
      skull = p(400, 210, 0.18);
    const occiput = p(384, 170, 0.234),
      rear = p(420, 231),
      base = p(431, 346),
      pit = p(294, 374);
    const flash = p(245, 213, 0.091);
    const browRoot = p(268, 153, 0.145);
    const crown = p(319, 133, 0.108);
    const top = p(322, 128);
    const tuft = p(285, 143, 0.045);
    const fold = p(300, 165, 0.041);
    function patch(color, ...pts) {
      face(head, color, ...pts);
    }
    patch(0xaec5ff, a, b, flash);
    patch(0x97abfe, b, c, flash);
    patch(0x869ef0, c, e, flash);
    patch(0x93adff, c, d, e);
    patch(0x6c89dd, d, fore, e);
    patch(0x3958aa, fore, tuft, e);
    patch(0x617ed7, d, tuft, fore);
    patch(0x5270c8, d, fold, tuft);
    patch(0x5772be, fold, e, tuft);
    patch(0x5a79c3, fore, top, tuft);
    patch(0x7695f6, flash, e, browRoot);
    patch(0x7694f6, flash, browRoot, f);
    patch(0x87a1f7, flash, f, a);
    patch(0x81a4ff, e, high, browRoot);
    patch(0x93abff, e, tip, high);
    patch(0x7697f8, high, tip, cut);
    patch(0x4e78dc, high, cut, g);
    patch(0x648ae8, browRoot, high, g, f);
    patch(0x3b64c6, g, cut, crest, h);
    patch(0x5176d4, cut, spur, crest);
    patch(0x3555ac, tip, spur, cut);
    patch(0x476bce, tip, crown, spur);
    patch(0x5b7ad2, crown, tip, e);
    patch(0x3255af, fold, crown, e);
    patch(0x294695, fold, top, crown);
    patch(0x4166bf, d, top, fold);
    patch(0x283d86, crown, crest, spur);
    patch(0x233868, crown, occiput, crest);
    patch(0x264484, crown, top, occiput);
    patch(midnight, h, crest, occiput, behind);
    patch(0x172443, h, behind, stripe);
    patch(0xe7e0e2, h, stripe, cheek);
    patch(0x161a2b, stripe, behind, ear, temple);
    patch(0x0e1534, temple, ear, nape, sideBurn);
    patch(0x4c74cb, behind, occiput, skull, ear);
    patch(0x587bd6, ear, skull, back, nape);
    patch(0x4164b3, back, skull, rear, base);
    patch(0x4c70cd, skull, occiput, top, rear);
    patch(0x3358a8, nape, back, base, neck);
    patch(0x3456ab, back, base, pit);
    patch(0x375cb8, nape, neck, sideBurn);
    patch(0xefe8ec, a, f, brow);
    patch(0xfaf4ed, brow, f, g, cheek);
    patch(0xfbf2e6, g, h, cheek);
    patch(0xede5e0, a, brow, hinge);
    patch(0xf7efea, hinge, brow, cheek);
    patch(0xfff4e7, hinge, cheek, stripe, temple);
    patch(0xfff8ef, hinge, temple, jaw);
    patch(0xfff6ef, temple, sideBurn, jaw);
    patch(0xeedbc4, jaw, sideBurn, throat);
    patch(0xf1e6dd, throat, sideBurn, neck);
    patch(0xe1d5cd, chin, throat, neck, pit);
    patch(0x223360, pit, neck, base);
    const bill = p(199, 286),
      bridge = p(249, 244, 0.068),
      bevel = p(268, 255, 0.121);
    patch(0x696670, bill, a, bridge);
    patch(0x3a3b46, bill, bridge, bevel);
    patch(ink, bridge, a, hinge, bevel);
    patch(ink, hinge, bevel, jaw);
    patch(0x262631, bill, bevel, jaw, chin);
    patch(0x100f17, chin, jaw, throat);
    patch(0x1b1b29, bill, p(247, 278), chin);
    const eye = (u, v, d = 0.018) => {
      const w = 0.215 + (u - 289) * 0.0033;
      const [x, y, z] = p(u, v, w);
      return [x + side * d * 0.856, y + d * 0.279, z + d * 0.512];
    };
    const rim = [
      [-18, -1],
      [-15, -10],
      [-9, -16],
      [4, -16],
      [14, -13],
      [19, -5],
      [17, 7],
      [12, 15],
      [4, 19],
      [-7, 17],
      [-15, 12],
      [-19, 6],
    ];
    const ring = (scale, d) => rim.map(([u, v]) => eye(289 + u * scale, 232 + v * scale, d));
    join(eyes, 0x464153, ring(1, 0.024), ring(0.85, 0.027));
    join(eyes, [coal, ink, ink, ink, ink, ink, ink, 0x372932, 0x57362a, coal, coal, coal], ring(0.85, 0.027), ring(0.68, 0.029));
    face(eyes, 0x020209, ...ring(0.68, 0.029));
    face(
      eyes,
      ink,
      eye(265, 246, 0.031),
      eye(280, 219, 0.031),
      eye(287, 217, 0.031),
      eye(313, 214, 0.031),
      eye(295, 220, 0.031),
      eye(281, 224, 0.031),
    );
    face(eyes, ink, eye(265, 246, 0.031), eye(280, 219, 0.031), eye(282, 225, 0.031), eye(271, 244, 0.031));
    face(
      eyes,
      0xfffdfa,
      eye(283, 227, 0.033),
      eye(286, 223, 0.033),
      eye(292, 224, 0.033),
      eye(293, 228, 0.033),
      eye(289, 233, 0.033),
      eye(284, 231, 0.033),
    );
  }

  // The breast follows the forward lean from the hips to the throat.
  const bib = [snow, snow, ice, royal, royal, cobalt, cobalt, cobalt, royal, royal, ice, snow, snow, snow];
  loft(
    chest,
    [
      [0, 0.455, -0.121, 0.345, 0.326],
      [0, 0.63, -0.095, 0.423, 0.398],
      [0, 0.874, 0.018, 0.51, 0.474],
      [0, 1.114, 0.164, 0.46, 0.419],
      [0, 1.313, 0.265, 0.401, 0.359],
      [0, 1.45, 0.32, 0.353, 0.32],
      [0, 1.59, 0.362, 0.278, 0.271],
    ],
    [cloud, royal, bib, bib, bib, bib],
    14,
  );
  loft(
    chest,
    [
      [0, 0.783, 0.025, 0.534, 0.5],
      [0, 0.798, 0.025, 0.553, 0.516],
      [0, 0.88, 0.052, 0.55, 0.527],
      [0, 0.898, 0.053, 0.534, 0.52],
    ],
    [shade, seam, hide],
    16,
  );
  for (const s of [-1, 1]) {
    const p = (x, y, z) => [s * x, y, z],
      arm = wings[Number(s > 0)];
    const x = s * 0.291,
      z = s < 0 ? -0.065 : -0.135;
    loft(
      root,
      [
        [x * 1.26, 0.072, z - 0.054, 0.067, 0.081],
        [x * 1.073, 0.318, z, 0.056, 0.063],
        [x * 1.045, 0.34, z, 0.122, 0.136],
        [x, 0.481, z, 0.164, 0.168],
        [x * 0.67, 0.596, z, 0.156, 0.159],
      ],
      [coal, cloud, ice, cloud],
      7,
    );
    for (const toe of [-1, 0, 1]) {
      const t = toe * 0.109;
      shaft(
        root,
        [x * 1.26, 0.071, z - 0.079],
        [x * 1.26 + t, 0.016, z + 0.294 - Math.abs(t) * 0.53],
        [
          [0, 0.055, 0.048],
          [0.42, 0.067, 0.067],
          [0.82, 0.044, 0.049],
          [1, 0.012, 0.022],
        ],
        [coal, coal, ink],
        5,
      );
    }
    // The bib and hem share the same waist edge. The sides end before the tail.
    const hem = [
      [
        p(0, 0.462, 0.561),
        p(0.205, 0.479, 0.524),
        p(0.375, 0.512, 0.391),
        p(0.508, 0.556, 0.227),
        p(0.543, 0.593, 0.025),
        p(0.494, 0.589, -0.262),
      ],
      [
        p(0, 0.493, 0.56),
        p(0.206, 0.506, 0.522),
        p(0.374, 0.535, 0.394),
        p(0.51, 0.58, 0.224),
        p(0.545, 0.618, 0.025),
        p(0.495, 0.621, -0.27),
      ],
      [
        p(0, 0.758, 0.533),
        p(0.187, 0.758, 0.492),
        p(0.367, 0.764, 0.393),
        p(0.487, 0.779, 0.231),
        p(0.542, 0.792, 0.027),
        p(0.48, 0.807, -0.248),
      ],
      [
        p(0, 0.876, 0.55),
        p(0.184, 0.876, 0.525),
        p(0.367, 0.876, 0.424),
        p(0.502, 0.876, 0.269),
        p(0.542, 0.876, 0.038),
        p(0.47, 0.876, -0.248),
      ],
    ];
    join(chest, seam, hem[0], hem[1], false);
    join(chest, [hide, 0x915938, hide, 0x774127, seam], hem[1], hem[2], false);
    join(chest, hide, hem[2], hem[3], false);
    const panels = [
      hem[3].slice(0, 3),
      [p(0, 1.042, 0.619), p(0.168, 1.042, 0.578), p(0.298, 1.054, 0.499)],
      [p(0, 1.238, 0.669), p(0.153, 1.243, 0.639), p(0.272, 1.262, 0.576)],
      [p(0, 1.264, 0.674), p(0.153, 1.27, 0.644), p(0.267, 1.291, 0.58)],
    ];
    for (let i = 1; i < panels.length; i++) join(chest, i === 3 ? tan : [saddle, 0x965632], panels[i - 1], panels[i], false);
    const pocket = (u, v) => p(u, 1.028 + v, 0.63 + v * 0.271 - 0.224 * u);
    face(chest, hide, pocket(0, -0.02), pocket(0.144, 0.03), pocket(0.154, 0.143), pocket(0, 0.143));
    face(chest, tan, pocket(0, 0.143), pocket(0.154, 0.143), pocket(0.154, 0.157), pocket(0, 0.157));
    for (const u of [0.016, 0.059, 0.102])
      face(chest, tan, pocket(u, 0.119), pocket(u + 0.024, 0.119), pocket(u + 0.024, 0.128), pocket(u, 0.128));

    // A solid shoulder strap bends over the feathers into a fastener on the bib.
    const strap = [
      [p(0.156, 1.255, 0.665), p(0.265, 1.262, 0.625)],
      [p(0.214, 1.424, 0.602), p(0.367, 1.437, 0.542)],
      [p(0.294, 1.562, 0.495), p(0.435, 1.582, 0.418)],
      [p(0.342, 1.645, 0.309), p(0.477, 1.61, 0.234)],
      [p(0.343, 1.579, 0.119), p(0.473, 1.555, 0.086)],
      [p(0.296, 1.419, -0.067), p(0.407, 1.405, -0.05)],
      [p(0.22, 1.152, -0.22), p(0.335, 1.133, -0.158)],
      [p(0.18, 0.886, -0.449), p(0.281, 0.887, -0.394)],
    ];
    const yoke = strap.slice(1, 6).map(([a, b]) => [a[0] * 0.69, a[1] - 0.188, a[2]]);
    join(
      chest,
      [royal, royal, royal, cobalt],
      strap.slice(1, 6).map((row) => row[0]),
      yoke,
      false,
    );
    for (let i = 1; i < 5; i++) {
      const a = strap[i],
        b = strap[i + 1];
      const ridge = ([x, y, z]) => [x, y - 0.023, z];
      face(chest, i === 1 ? frost : royal, ridge(a[1]), ridge(b[1]), p(0.538, 1.29, 0.227));
      face(chest, royal, a[1], b[1], ridge(b[1]), ridge(a[1]));
    }
    const binding = strap.map(([a, b], i) => {
      const inner = ([x, y, z]) => [x - s * 0.019, y - 0.02, z + (i - 3) * 0.008];
      return [a, mix(a, b, 0.075), mix(a, b, 0.92), b, inner(b), inner(a)].map((v, j) =>
        mapped(v, [253, 256, 289, 292, 289, 256][j], 324 + 25 * i),
      );
    });
    sections(
      chest,
      binding,
      binding.slice(1).map(() => [saddle, hide, 0xb57441, seam, shade, seam]),
    );
    const buckle = (u, v, d = 0) => p(0.209 + u, 1.308 + v, 0.661 - 0.45 * u - 0.18 * v + d);
    const frame = (a, b) => [
      buckle(-a * 0.63, -b),
      buckle(a * 0.63, -b),
      buckle(a, -b * 0.62),
      buckle(a, b * 0.62),
      buckle(a * 0.63, b),
      buckle(-a * 0.63, b),
      buckle(-a, b * 0.62),
      buckle(-a, -b * 0.62),
    ];
    join(chest, [brass, gold, light, gold], frame(0.065, 0.062), frame(0.045, 0.041));
    face(chest, shade, ...frame(0.045, 0.041));
    face(
      chest,
      brass,
      buckle(-0.006, -0.049, 0.006),
      buckle(0.006, -0.049, 0.006),
      buckle(0.006, 0.007, 0.006),
      buckle(-0.006, 0.007, 0.006),
    );
    shaft(
      chest,
      buckle(0, 0.078, -0.024),
      buckle(0, 0.078, 0.008),
      [
        [0, 0.019],
        [1, 0.013],
      ],
      [gold],
      6,
    );

    // Belt pouch with a bevel around the flap and rivets.
    const bag = (u, v, d) =>
      mapped(p(0.51 + d - 0.042 * u - 0.164 * v, 0.766 + v + 0.171 * u, 0.049 + u - 0.16 * v), 190 - u * 280, 393 - v * 300);
    const corners = (v, w, d) => [
      bag(-w, v, 0.002),
      bag(w, v, 0.002),
      bag(w, v, d - 0.024),
      bag(w - 0.022, v, d),
      bag(-w + 0.022, v, d),
      bag(-w, v, d - 0.024),
    ];
    sections(
      chest,
      [corners(-0.155, 0.112, 0.109), corners(-0.132, 0.151, 0.135), corners(0.075, 0.162, 0.139), corners(0.101, 0.155, 0.115)],
      [seam, [shade, hide, saddle, hide, saddle, seam], saddle],
    );
    sections(
      chest,
      [corners(0.006, 0.156, 0.158), corners(0.034, 0.174, 0.158), corners(0.149, 0.171, 0.138), corners(0.17, 0.161, 0.111)],
      [seam, [hide, hide, tan, saddle, tan, hide], tan],
    );
    for (const u of [-0.104, 0.104]) {
      shaft(
        chest,
        bag(u, 0.048, 0.156),
        bag(u, 0.048, 0.177),
        [
          [0, 0.018],
          [0.65, 0.02],
          [1, 0.013],
        ],
        [brass, gold],
        6,
      );
    }
    face(chest, hide, bag(-0.029, -0.077, 0.155), bag(0.029, -0.077, 0.155), bag(0.029, 0.063, 0.17), bag(-0.029, 0.063, 0.17));
    shaft(
      chest,
      bag(0, -0.039, 0.163),
      bag(0, -0.039, 0.18),
      [
        [0, 0.022],
        [1, 0.017],
      ],
      [gold],
      6,
    );
    for (const u of [-0.061, 0, 0.061]) {
      face(chest, tan, bag(u, -0.09, 0.143), bag(u + 0.033, -0.09, 0.143), bag(u + 0.033, -0.097, 0.143), bag(u, -0.097, 0.143));
    }
    // A bent wing, with the pale band continuing right around the elbow.
    const profiles =
      s < 0
        ? [
            [0.366, 1.191, -0.232, 0.073, 0.115],
            [0.469, 1.137, -0.038, 0.199, 0.242],
            [0.52, 1.046, 0.207, 0.186, 0.193],
            [0.519, 1.037, 0.304, 0.168, 0.176],
            [0.493, 1.045, 0.517, 0.145, 0.141],
            [0.469, 1.06, 0.651, 0.123, 0.12],
            [0.422, 1.092, 0.877, 0.079, 0.093],
          ]
        : [
            [0.357, 1.216, -0.265, 0.101, 0.102],
            [0.478, 1.167, -0.022, 0.196, 0.231],
            [0.545, 1.116, 0.139, 0.202, 0.2],
            [0.588, 1.09, 0.257, 0.188, 0.168],
            [0.562, 1.043, 0.439, 0.156, 0.149],
            [0.533, 1.018, 0.522, 0.145, 0.141],
            [0.412, 0.973, 0.798, 0.122, 0.118],
          ];
    const sectionsAt = profiles.map(([x, y, z, w, h]) =>
      Array.from({ length: 9 }, (_, i) => {
        const a = (i * 2 * Math.PI) / 9;
        return p(x + w * Math.sin(a), y + h * Math.cos(a), z + h * 0.22 * Math.cos(a));
      }),
    );
    sections(arm, sectionsAt, [
      royal,
      royal,
      cobalt,
      [snow, frost, ice, cloud, cloud, cloud, ice, frost, snow],
      ice,
      [0x8193c1, 0x7687ad, 0x646f91, 0x575974],
    ]);
    const bars = [
      [
        [0.331, 1.375, 0.098],
        [0.486, 1.45, 0.127],
        [0.639, 1.38, 0.164],
        [0.708, 1.247, 0.165],
        [0.684, 1.12, 0.122],
        [0.583, 0.965, 0.109],
      ],
      [
        [0.357, 1.294, -0.218],
        [0.49, 1.315, -0.206],
        [0.666, 1.231, -0.164],
        [0.713, 1.091, -0.108],
        [0.681, 0.973, -0.066],
        [0.56, 0.897, -0.021],
      ],
      [
        [0.393, 1.229, -0.334],
        [0.496, 1.239, -0.334],
        [0.657, 1.154, -0.282],
        [0.707, 1.047, -0.206],
        [0.666, 0.915, -0.149],
        [0.553, 0.838, -0.097],
      ],
      [
        [0.39, 1.177, -0.408],
        [0.505, 1.15, -0.447],
        [0.643, 1.074, -0.385],
        [0.688, 0.967, -0.322],
        [0.655, 0.864, -0.263],
        [0.55, 0.773, -0.195],
      ],
      [
        [0.375, 1.14, -0.456],
        [0.477, 1.096, -0.522],
        [0.615, 1.018, -0.474],
        [0.653, 0.893, -0.435],
        [0.633, 0.801, -0.38],
        [0.53, 0.736, -0.298],
      ],
      [
        [0.34, 1.064, -0.566],
        [0.464, 1.007, -0.621],
        [0.569, 0.933, -0.588],
        [0.619, 0.822, -0.563],
        [0.562, 0.723, -0.51],
        [0.47, 0.668, -0.425],
      ],
    ].map((row) => row.map((v) => flip(s, v)));
    const vane = (point, row, column) => mapped(point, 264 + row * 39, 9 + column * 41);
    bars.forEach((row, i) => row.forEach((point, j) => vane(point, i, j)));
    const featherBand = [sky, royal, royal, cobalt, marine];
    join(arm, featherBand, bars[0], bars[1], false);
    join(arm, [royal, royal, cobalt, marine, marine], bars[1], bars[2], false);
    join(arm, marine, bars[2], bars[3], false);
    join(arm, midnight, bars[3], bars[4], false);
    join(arm, [royal, royal, cobalt, cobalt, marine], bars[4], bars[5], false);
    for (let j = 0; j < 5; j++) {
      const cover = (t, u, out) => {
        const a = mix(bars[1][j], bars[1][j + 1], u);
        const b = mix(bars[3][j], bars[3][j + 1], u);
        const f = mix(a, b, t);
        f[0] += s * out;
        return vane(f, 1 + 2 * t, j + u);
      };
      const cap = cover(1.02, 0.51, 0.052);
      face(arm, j === 0 ? ice : snow, cover(0.33, 0, 0.04), cover(0.36, 1, 0.04), cover(0.87, 0.91, 0.045), cap, cover(0.92, 0.09, 0.046));
      face(
        arm,
        cobalt,
        cover(-0.17, 0, 0.035),
        cover(-0.17, 1, 0.035),
        cover(0.4, 0.91, 0.05),
        cover(0.55, 0.47, 0.045),
        cover(0.432, 0.02, 0.05),
      );
    }
    for (let j = 0; j < 5; j++) {
      const a = bars[5][j],
        b = bars[5][j + 1];
      const tip = vane(p(0.363 + j * 0.019, 0.708 - j * 0.018, -0.803 + j * 0.031), 6.1, j + 0.5);
      face(arm, [cobalt, royal, cobalt, marine, midnight][j], a, b, tip);
      face(arm, marine, b, p(0.354, 0.79, -0.319), tip);
      face(arm, cobalt, tip, p(0.354, 0.79, -0.319), a);
    }
    const loop = bars[4].map((v, i) => mix(v, bars[5][i], 0.14));
    const edge = bars[5].map((v, i) => mix(v, bars[4][i], 0.24));
    const pad = (row, xUV) => row.map(([x, y, z], j) => vane([x + s * 0.02, y + 0.004, z - 0.008], xUV, j));
    join(arm, hide, pad(loop, 4.14), pad(edge, 4.76), false);
    join(arm, seam, pad(edge, 4.76), bars[5], false);
    const inner = p(0.35, 1.004, -0.19);
    for (const j of [0, 5]) for (let i = 1; i < bars.length; i++) face(arm, cobalt, bars[i - 1][j], bars[i][j], inner);
    for (let j = 1; j < 6; j++) face(arm, royal, bars[0][j - 1], bars[0][j], p(0.47, 1.12, 0.235));
    // Fingers close around the mallet on the far wing and brace on the wood on the near wing.
    const hand = s < 0 ? p(0.405, 1.092, 0.905) : p(0.396, 0.952, 0.827);
    shaft(
      arm,
      profiles
        .at(-2)
        .slice(0, 3)
        .map((v, i) => (i ? v : s * v)),
      hand,
      [
        [0.65, 0.104],
        [0.84, 0.107],
        [1, 0.119],
      ],
      [0x51526d, coal],
      7,
    );
    for (let j = 0; j < 3; j++) {
      const base = s < 0 ? p(0.47, 1.159 - j * 0.069, 0.871) : p(0.465 - j * 0.069, 0.979, 0.798);
      const end = s < 0 ? p(0.318, 1.137 - j * 0.065, 1.017) : p(0.432 - j * 0.072, 0.887, 0.994 - j * 0.015);
      shaft(
        arm,
        base,
        end,
        [
          [0, 0.054],
          [0.52, 0.056],
          [0.84, 0.049],
          [1, 0.032],
        ],
        [0x505067, coal, ink],
        6,
      );
    }
    // Long paired tail fans with a pale terminal bar.
    const tail = [
      [
        [0.005, 0.795, -0.359],
        [0.121, 0.731, -0.361],
        [0.222, 0.639, -0.379],
      ],
      [
        [0.014, 0.501, -0.867],
        [0.115, 0.429, -0.867],
        [0.167, 0.345, -0.867],
      ],
      [
        [0.021, 0.373, -1.069],
        [0.088, 0.313, -1.061],
        [0.15, 0.249, -1.068],
      ],
      [
        [0.035, 0.345, -1.093],
        [0.088, 0.296, -1.091],
        [0.146, 0.225, -1.091],
      ],
      [
        [0.025, 0.31, -1.121],
        [0.085, 0.237, -1.122],
        [0.136, 0.168, -1.119],
      ],
    ].map((row) => row.map((v) => flip(s, v)));
    tail.forEach((row, i) => row.forEach((point, j) => mapped(point, [266, 412, 469, 482, 497][i], 233 + j * 32)));
    for (let j = 1; j < tail.length; j++)
      join(chest, [[cobalt, marine], [royal, cobalt], midnight, snow][j - 1], tail[j - 1], tail[j], false);
  }

  const startTool = positions.length;
  const grip = [-0.405, 0.856, 0.774],
    end = [-0.405, 1.702, 1.258];
  shaft(
    wrist,
    grip,
    end,
    [
      [0, 0.059],
      [0.034, 0.066],
      [0.094, 0.063],
      [0.13, 0.049],
      [0.715, 0.05],
      [0.778, 0.064],
      [0.93, 0.063],
      [1, 0.042],
    ],
    [hide, tan, hide, saddle, hide, shade, gold],
    8,
  );
  const hammerHead = (z, w, h) =>
    [
      [-0.73, -1],
      [0.73, -1],
      [1, -0.73],
      [1, 0.73],
      [0.73, 1],
      [-0.73, 1],
      [-1, 0.73],
      [-1, -0.73],
    ].map(([u, v]) => [-0.405 + u * w, 1.574 + v * h * 0.88 - z * 0.47, 1.188 + z * 0.88 + v * h * 0.47]);
  const steel = [0x393747, 0x565562, 0x484858, 0x696979, 0x78778a, 0x686874, 0x454551, 0x403d4c];
  sections(
    wrist,
    [
      hammerHead(-0.327, 0.087, 0.086),
      hammerHead(-0.279, 0.094, 0.104),
      hammerHead(-0.113, 0.101, 0.117),
      hammerHead(-0.094, 0.123, 0.132),
      hammerHead(0.094, 0.123, 0.132),
      hammerHead(0.112, 0.098, 0.105),
      hammerHead(0.222, 0.107, 0.116),
      hammerHead(0.249, 0.119, 0.132),
      hammerHead(0.316, 0.12, 0.132),
      hammerHead(0.34, 0.101, 0.109),
    ],
    [0x71707a, steel, 0x292838, coal, ink, steel, 0x949198, 0x676572, 0x9e9eac],
  );
  shaft(
    wrist,
    [-0.283, 1.574, 1.188],
    [-0.263, 1.574, 1.188],
    [
      [0, 0.038],
      [0.64, 0.039],
      [1, 0.027],
    ],
    [brass, gold],
    6,
  );

  const angle = 0.46;
  for (let i = startTool; i < positions.length; i += 3) {
    const y = positions[i + 1] - 1.092,
      z = positions[i + 2] - 0.905;
    positions[i + 1] = 1.164 + y * Math.cos(angle) - z * Math.sin(angle);
    positions[i + 2] = 1.16 + y * Math.sin(angle) + z * Math.cos(angle);
  }
}

export function makeBench({ box, taper, root }) {
  const oak = 0xae774c,
    dark = 0x72462e,
    iron = 0x534956;
  for (const s of [-1, 1]) {
    const x = s * 0.678;
    for (const d of [-1, 1]) {
      const z = d * 0.321;
      box(root, oak, [x, 0.392, z], [0.171, 0.784, 0.164]);
      box(root, dark, [x, 0.636, z], [0.186, 0.085, 0.184]);
      box(root, 0xb78451, [x, 0.71, z], [0.208, 0.083, 0.191]);
      taper(root, iron, [x, 0.669, z + d * 0.081], [x, 0.669, z + d * 0.108], 0.023, 0.019, 6);
      box(root, dark, [x, 0.772, d * 0.455], [0.083, 0.17, 0.056]);
      taper(root, 0xcb9860, [x, 0.785, d * 0.477], [x, 0.785, d * 0.497], 0.019, 0.014, 6);
    }
    box(root, 0x935d3b, [x, 0.253, 0], [0.096, 0.117, 0.747]);
    box(root, 0x895535, [0, 0.34, s * 0.319], [1.409, 0.092, 0.086]);
    box(root, dark, [0, 0.704, s * 0.326], [1.476, 0.118, 0.105]);
    box(root, 0x8c5533, [x, 0.663, 0], [0.167, 0.178, 0.75]);
    box(root, 0x975e34, [x, 0.451, 0], [0.074, 0.076, 0.703], [s * 0.664, 0, 0]);
    box(root, 0xe1aa68, [x, 0.86, 0], [0.101, 0.166, 0.963]);
    for (const z of [-0.372, 0.381]) taper(root, iron, [x, 0.935, z], [x, 0.952, z], 0.023, 0.019, 6);
  }
  for (let i = 0; i < 5; i++) {
    const z = (i - 2) * 0.189;
    const w = [1.808, 1.851, 1.835, 1.844, 1.81][i];
    const wood = [0xe5aa69, 0xd89d60, 0xe4af77, 0xd99c5b, 0xd49a61][i];
    box(root, wood, [0, 0.853, z], [w, 0.16, 0.185]);
    box(root, 0xf0bf83, [0, 0.929, z + 0.088], [w - 0.023, 0.009, 0.009]);
    for (const x of [-w / 2, w / 2]) {
      box(root, 0x9b623b, [x, 0.847, z + 0.016], [0.004, 0.011, 0.082]);
      box(root, 0xb68151, [x, 0.861, z - 0.037], [0.004, 0.03, 0.01]);
    }
  }
  box(root, 0xc49057, [-0.27, 0.963, 0.177], [0.878, 0.059, 0.291]);
  box(root, 0xe3b46d, [-0.27, 0.988, 0.177], [0.884, 0.017, 0.296]);
  taper(root, iron, [-0.38, 0.99, 0.18], [-0.38, 1.026, 0.18], 0.019, 0.019, 6);
  const nail = [-0.38, 1.036, 0.18];
  taper(root, 0x6a6160, [-0.38, 1.025, 0.18], nail, 0.042, 0.039, 7);
  for (const t of [0, 0.109]) {
    taper(root, iron, [0.221 + t, 0.948, 0.211], [0.31 + t, 0.948, 0.28], 0.012, 0.003, 5);
    taper(root, iron, [0.219 + t, 0.948, 0.209], [0.232 + t, 0.948, 0.22], 0.022, 0.021, 6);
  }
  return nail;
}
