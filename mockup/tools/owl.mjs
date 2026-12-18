import { meshTools } from "./mesh.mjs";
import { Color, TorusGeometry, CylinderGeometry } from "three";

const gold = 0xe3a74d,
  honey = 0xffcf72,
  bronze = 0x98602e,
  walnut = 0x674335;
const slate = 0x374b60,
  midnight = 0x1f2b39,
  blue = 0x425b70,
  lining = 0x253342;
const ivory = 0xfff4e9,
  blush = 0xe9d6c6,
  sand = 0xd7bda8;
const mix = (a, b, t) => a.map((v, i) => v + (b[i] - v) * t);

// Orthographic landmarks in the 750 × 724 workshop study, with depth measured along the terrace.
function point(u, v, depth) {
  const across = (u - 275) / 248.424;
  return [
    across * Math.cos(0.58) - depth * Math.sin(0.58),
    (576.17 - v + 72.23 * depth) / 237.69,
    across * Math.sin(0.58) + depth * Math.cos(0.58),
  ];
}

export function makeOwl({ root, chest, joint, bones, positions, indices, colors, joints, weights, uv }) {
  const head = joint("OwlHead", chest, 0, 1.035, 0.206);
  const paper = joint("Folio", chest, 0, 0.615, 0.91);
  const vertexIds = new Map();
  function vertex(bone, tint, pos) {
    const key = [bone.name, tint, ...pos].join();
    if (vertexIds.has(key)) return vertexIds.get(key);
    const id = positions.length / 3;
    const [x, y, z] = pos;
    const color = new Color(tint);
    const u = 275 + 248.424 * (x * Math.cos(0.58) + z * Math.sin(0.58));
    const v = 576.17 - y * 237.69 + 72.23 * (z * Math.cos(0.58) - x * Math.sin(0.58));
    const eye = bone.name.endsWith("Eye");
    uv.push(eye ? 0.77 : u / 750, eye ? 0.23 : v / 724);
    const rim = Math.max(0, 1 - Math.abs(u - 172) / 95) * Math.max(0, (230 - v) / 160);
    const metal = [gold, honey, bronze, 0x725541, 0x574137, 0xb0834a].includes(tint);
    const glint = metal ? Math.max(0, Math.sin(u * 0.061 - v * 0.037)) ** 6 : 0;
    const shade = 0.68 + Math.min(0.42, y * 0.24) - 0.13 * Math.max(0, -z) + rim * 0.52;
    if (tint === 0xfffdf0) color.setRGB(2, 2, 2);
    else if (color.r > color.g && color.g > color.b) color.lerp(new Color(0x925e53), 0.09);
    if (eye && tint === 0x130f0c) color.setRGB(0.005, 0.004, 0.003);
    else if (!eye) color.addScalar(0.01 + rim * 0.055 + glint * 0.32);
    positions.push(x, y, z);
    colors.push(...color.toArray().map((n) => Math.min(255, Math.round((n * shade + 0.003) * 255))));
    let anchor = 0;
    if (bone === head) anchor = Math.min(1, Math.max(0, (1.61 - y) * 4));
    if (bone === paper && z < 0.66) anchor = Math.min(1, Math.max(0, (0.66 - z) * 2.6));
    if (bone === chest) anchor = Math.min(1, Math.max(0, (0.95 - y) * 1.65));
    joints.push(anchor === 1 ? 0 : bones.indexOf(bone), anchor && bone !== chest ? bones.indexOf(chest) : 0, 0, 0);
    weights.push(1 - anchor, anchor, 0, 0);
    vertexIds.set(key, id);
    return id;
  }
  const { face, band, loft, loop, rod } = meshTools(vertex, indices);
  const p = point;
  const h = (color, ...pts) => face(head, color, ...pts);
  const crown = p(306, 61, 0.16),
    peak = p(334, 104, 0.369),
    brow = p(354, 176, 0.479);
  const back = p(215, 96, -0.274),
    nape = p(215, 246, -0.326);
  const bridge = p(344, 197, 0.54),
    chin = p(323, 276, 0.431);
  for (const near of [true, false]) {
    const pair = (u, v, d, x, y, z) => (near ? p(u, v, d) : p(x, y, z));
    const tip = pair(181, 38, 0.45, 416, 38, -0.157);
    const barb = pair(195, 81, 0.429, 412, 93, -0.16);
    const base = pair(211, 99, 0.487, 394, 120, -0.093);
    const outer = pair(167, 133, 0.23, 388, 133, -0.193);
    const side = pair(148, 209, 0.159, 401, 203, -0.145);
    const neck = pair(209, 270, 0.254, 370, 277, 0.035);
    const ear = pair(251, 78, 0.322, 363, 80, 0.077);
    const rootBrow = pair(269, 122, 0.486, 381, 128, 0.153);
    const inner = pair(289, 136, 0.544, 378, 139, 0.213);
    const edge = pair(219, 154, 0.503, 404, 157, 0.074);
    const cheek = pair(217, 222, 0.539, 403, 217, 0.073);
    const lower = pair(262, 261, 0.547, 380, 258, 0.189);
    const ridge = pair(241, 209, 0.601, 398, 208, 0.182);
    const malar = pair(291, 236, 0.605, 372, 234, 0.313);
    const upper = pair(278, 150, 0.605, 383, 150, 0.24);
    const hinge = pair(319, 174, 0.601, 368, 171, 0.369);
    const bill = pair(322, 224, 0.605, 358, 223, 0.395);
    h(0xe9ac83, back, ear, crown);
    h(0xc38764, ear, crown, peak);
    h(0xc88f6d, ear, peak, rootBrow);
    h(near ? 0xb67a59 : 0x996347, rootBrow, peak, brow);
    h(0x956144, rootBrow, brow, inner);
    h(0xf0b57b, tip, ear, rootBrow);
    h(0xbb7e57, tip, rootBrow, inner);
    h(0x845035, tip, inner, base);
    h(0x72422e, tip, base, barb);
    const tuft = pair(185, 71, 0.471, 422, 68, -0.098);
    h(0x85523b, tuft, base, barb);
    h(0x784531, tuft, base, barb);

    h(0xa36541, barb, base, outer);
    h(0xd99a66, back, outer, base, ear);
    h(0xeeac74, outer, edge, base);
    h(0xc7875d, base, edge, rootBrow);
    h(0xb27752, rootBrow, edge, inner);
    h(0xca8b61, outer, side, edge);
    h(0xa86c49, side, cheek, edge);
    h(0x935938, side, neck, cheek);
    h(0xa77152, neck, lower, cheek);
    h(0x875337, back, nape, side, outer);
    h(0x9a6445, nape, neck, side);
    h(0xb37a53, neck, nape, chin, lower);
    h(0xfff8ed, inner, brow, hinge, upper);
    h(ivory, brow, bridge, hinge);
    h(0xfffbf0, edge, inner, upper);
    const brows = pair(282, 139, 0.618, 389, 136, 0.307);
    h(
      0x8c5a38,
      brows,
      pair(296, 144, 0.642, 386, 145, 0.318),
      pair(313, 162, 0.681, 372, 158, 0.379),
      pair(295, 155, 0.657, 378, 154, 0.351),
    );
    const scallop = [
      pair(216, 151, 0.545, 405, 156, 0.166),
      pair(222, 174, 0.571, 397, 167, 0.178),
      pair(213, 177, 0.553, 404, 177, 0.189),
      pair(224, 198, 0.604, 395, 197, 0.188),
      pair(215, 221, 0.579, 405, 218, 0.199),
      pair(236, 224, 0.599, 393, 218, 0.22),
      pair(247, 245, 0.594, 390, 235, 0.207),
      pair(253, 239, 0.605, 386, 228, 0.219),
      pair(274, 261, 0.569, 376, 250, 0.211),
    ];
    for (let i = 0; i < scallop.length - 1; i++)
      h(
        [0xfceee0, 0xf8e7d7, 0xf6e4d3, 0xf7e4d6, 0xf6e5d7, 0xf6e5d8, 0xeed5c3, 0xe7cfbd][i],
        scallop[i],
        scallop[i + 1],
        pair(279, 203, 0.628, 382, 202, 0.296),
      );
    h(0xe7c9ad, edge, upper, ridge);
    h(0xf3dfcd, edge, ridge, cheek);
    h(0xfff4e8, cheek, ridge, malar, lower);
    h(0xefd9c4, lower, malar, chin);
    h(blush, malar, bill, chin);
    h(ivory, bill, bridge, chin);
    h(0xf6e2ce, ridge, upper, hinge, bill, malar);
    h(0xe4c4a4, hinge, bridge, bill);
    const [cx, cy, depth, rx, ry] = near ? [296, 194, 0.664, 21, 22] : [379, 190, 0.368, 14, 20];
    const center = p(cx, cy, depth);
    const eye = joint(near ? "OwlLeftEye" : "OwlRightEye", head, center[0], center[1] - 1.485, center[2] - 0.206);
    const iris = (s, z) => loop(14, (u, v) => p(cx + rx * s * u + v * 2, cy + ry * s * v, depth + z - (near ? 0.009 : 0.056) * u * s));
    band(eye, 0xd69a47, iris(1, 0), iris(0.82, 0.015));
    band(
      eye,
      [
        0x583324, 0x684022, 0x91622c, 0x996329, 0x9e6f32, 0x945c20, 0x77421c, 0x603216, 0x4f2a14, 0x492411, 0x492411, 0x492411, 0x492411,
        0x492411,
      ],
      iris(0.82, 0.015),
      iris(0.64, 0.026),
    );
    face(eye, 0x130f0c, ...iris(0.65, 0.029));
    face(eye, 0xfffdf0, ...loop(7, (u, v) => p(cx - 4 + 3.8 * u, cy - 6 + 3.9 * v, depth + 0.077)));
    const [gx, gy, gw, gh, gd] = near ? [299, 197, 34, 36, 0.749] : [392, 193, 26, 35, 0.451];
    const frame = (w, offset) =>
      loop(22, (u, v) => p(gx + (gw + w) * u - 6 * v, gy + (gh + w) * v, gd + offset - (near ? 0.024 : 0.105) * u));
    band(head, 0x593b29, frame(2.6, 0), frame(2, 0.015));
    band(head, near ? 0x725541 : 0x574137, frame(2, 0.015), frame(-1.6, 0.015));
    band(head, 0xb0834a, frame(-1.6, 0.015), frame(-2.6, 0));
    rod(head, 0xffdf97, p(gx - gw, gy - 3, gd + 0.094), p(gx - gw, gy + 0.7, gd + 0.094), 0.008);
    rod(head, 0xfff6e1, p(gx + gw - 3, gy + 7, gd + 0.021), p(gx + gw - 4, gy + 11, gd + 0.021), 0.007);
    const glint = (t, w) =>
      p(gx + (gw + w) * Math.cos(t) - 6 * Math.sin(t), gy + (gh + w) * Math.sin(t), gd + 0.02 - (near ? 0.024 : 0.105) * Math.cos(t));
    for (let k = 0; k < 4; k++)
      h(0xffdc8e, glint(3.5 + k * 0.2, 2), glint(3.7 + k * 0.2, 2), glint(3.7 + k * 0.2, -0.4), glint(3.5 + k * 0.2, -0.4));
    const temple = pair(264, 191, 0.778, 419, 185, 0.369);
    const bend = pair(213, 165, 0.676, 423, 184, 0.26);
    rod(head, 0x523628, temple, bend, 0.01);
    rod(head, 0x67422a, bend, pair(174, 144, 0.296, 391, 151, -0.012), 0.01, 0.006);
    rod(head, bronze, temple, pair(268, 192, 0.794, 425, 186, 0.38), 0.016, 0.014);
  }
  const nose = p(346, 207, 0.73),
    tip = p(354, 254, 0.722),
    left = p(322, 226, 0.643),
    right = p(365, 223, 0.584);
  h(0xaf5f18, bridge, left, nose);
  h(0xe18b1a, bridge, nose, right);
  h(0xe19118, left, nose, tip);
  h(0xffbc30, nose, right, tip);
  h(0x864218, left, tip, p(335, 252, 0.576));
  h(0x9c5415, left, p(335, 252, 0.576), right);
  rod(head, 0x63422d, p(332, 198, 0.735), p(347, 192, 0.717), 0.011);
  rod(head, 0x6d4f39, p(347, 192, 0.717), p(366, 197, 0.58), 0.011);

  const body = (y, w, z, d) => loop(12, (u, v) => [w * v, y, z + d * u]);
  loft(
    chest,
    [0x926144, 0xa9754d, sand, blush, ivory],
    [
      body(0.205, 0.288, 0.016, 0.29),
      body(0.394, 0.433, 0.007, 0.36),
      body(0.88, 0.487, 0.08, 0.405),
      body(1.15, 0.445, 0.1, 0.42),
      body(1.39, 0.376, 0.165, 0.354),
      body(1.62, 0.29, 0.17, 0.25),
    ],
  );
  for (const s of [-1, 1]) {
    const x = s * 0.388;
    rod(root, 0xbd7825, [x, 0.32, 0], [x, 0.074, 0.046], 0.077, 0.062);
    for (const t of [-1, 0, 1]) {
      const a = [x + t * 0.047, 0.084, 0.041],
        b = [x + t * 0.117, 0.052, 0.38 - Math.abs(t) * 0.038];
      rod(root, 0xce8a2d, a, b, 0.055, 0.043);
      rod(root, 0xd28a26, b, [b[0] + t * 0.022, 0.012, b[2] + 0.068], 0.044, 0.008);
    }
    const q = (u, v, d) => (s < 0 ? p(u, v, d) : p(u, v + Math.max(0, 330 - v) * 0.35, d).map((n, i) => (i === 0 ? -n * 0.805 : n)));
    const bib = [
      q(254, 252, 0.537),
      q(281, 249, 0.566),
      q(305, 231, 0.557),
      q(329, 223, 0.586),
      q(334, 304, 0.597),
      q(312, 335, 0.594),
      q(288, 304, 0.59),
    ];
    for (let i = 0; i < 7; i++)
      face(chest, [blush, ivory, blush, sand, blush, ivory, sand][i], bib[i], bib[(i + 1) % 7], q(306, 270, 0.627));
    const folds = [
      [
        [241, 325, 0.687],
        [177, 302, 0.57],
        [131, 274, 0.442],
        [87, 300, 0.29],
        [116, 297, 0.01],
        [170, 292, -0.259],
        [202, 274, -0.46],
      ],
      [
        [229, 430, 0.712],
        [151, 459, 0.683],
        [75, 448, 0.48],
        [44, 412, 0.33],
        [66, 421, 0.06],
        [114, 422, -0.32],
        [171, 418, -0.585],
      ],
      [
        [193, 548, 0.697],
        [120, 569, 0.648],
        [77, 577, 0.55],
        [38, 553, 0.299],
        [47, 545, 0.053],
        [90, 539, -0.398],
        [143, 531, -0.669],
      ],
      [
        [190, 560, 0.697],
        [117, 581, 0.648],
        [75, 589, 0.55],
        [34, 565, 0.299],
        [45, 557, 0.053],
        [87, 551, -0.398],
        [140, 543, -0.669],
      ],
    ].map((row) => row.map((a) => q(...a)));
    band(chest, [midnight, slate, blue, lining, slate, midnight], folds[0], folds[1], false);
    band(chest, [midnight, lining, slate, midnight, slate, midnight], folds[1], folds[2], false);
    band(chest, bronze, folds[2], folds[3], false);
    for (let j = 0; j < 3; j++) {
      const a = folds[j][0],
        b = folds[j + 1][0];
      face(chest, gold, a, b, mix(b, folds[j + 1][1], 0.1), mix(a, folds[j][1], 0.1));
    }
    const hood = [
      [
        [330, 292, 0.496],
        [259, 260, 0.581],
        [193, 232, 0.494],
        [146, 190, 0.235],
        [155, 209, -0.084],
        [200, 215, -0.341],
      ],
      [
        [301, 323, 0.624],
        [240, 284, 0.65],
        [171, 248, 0.539],
        [113, 231, 0.33],
        [133, 247, 0.039],
        [184, 239, -0.355],
      ],
      [
        [292, 330, 0.669],
        [216, 300, 0.662],
        [136, 261, 0.531],
        [61, 304, 0.348],
        [100, 297, -0.004],
        [176, 278, -0.485],
      ],
      [
        [288, 344, 0.662],
        [211, 313, 0.662],
        [131, 275, 0.531],
        [60, 316, 0.348],
        [98, 310, -0.004],
        [172, 291, -0.485],
      ],
      [
        [286, 350, 0.64],
        [210, 318, 0.65],
        [131, 280, 0.512],
        [62, 338, 0.322],
        [105, 321, -0.04],
        [178, 301, -0.491],
      ],
    ].map((row) => row.map((a) => q(...a)));
    band(chest, [lining, slate, blue, slate, midnight], hood[0], hood[1], false);
    band(chest, [lining, slate, slate, midnight, lining], hood[1], hood[2], false);
    band(chest, [gold, gold, honey, bronze, gold], hood[2], hood[3], false);
    band(chest, 0x694128, hood[3], hood[4], false);
    band(
      chest,
      0xffdd91,
      hood[2],
      hood[2].map((v, i) => mix(v, hood[3][i], 0.13)),
      false,
    );
    for (let j = 0; j < 5; j++) face(chest, lining, hood[4][j], hood[4][j + 1], q(158, 266, 0.053));
    band(
      chest,
      midnight,
      hood[0],
      hood[0].map(([x, y, z]) => [x * 0.56, y - 0.29, z]),
      false,
    );
    const clasp = (w, d) => loop(10, (u, v) => q(279 + w * u, 322 + w * v, 0.7 + d));
    rod(chest, gold, q(250, 298, 0.704), q(266, 317, 0.712), 0.004, 0.009);
    rod(chest, gold, q(284, 332, 0.705), q(294, 351, 0.703), 0.008, 0.006);
    band(chest, gold, clasp(14, 0), clasp(11, 0.018));
    band(chest, bronze, clasp(11, 0.018), clasp(7, 0.018));
    face(chest, midnight, ...clasp(7, 0.019));
  }

  // The parchment curves across the grip. Details use the same surface coordinates.
  function sheet(u, v, offset = 0) {
    return p(
      233 + 181 * u + 98 * v,
      469 - 26 * u - 199 * v + 11 * Math.sin(Math.PI * u),
      0.795 - 0.514 * u + 0.253 * v - 0.06 * Math.sin(Math.PI * u) + offset,
    );
  }
  const edge = (v) => Array.from({ length: 9 }, (_, i) => sheet(i / 8, v));
  band(paper, [0xc89c68, 0xd5ab79, 0xd3a976, 0xd2a879, 0xd1a576, 0xd2a776, 0xd8ae7d, 0xdeb982], edge(0), edge(1), false);
  band(
    paper,
    0xffe3ac,
    edge(0.987).map((a) => [a[0], a[1], a[2] + 0.005]),
    edge(1),
    false,
  );
  function line(x, y, u, v, w = 0.0038) {
    const l = Math.hypot(u - x, v - y),
      a = ((v - y) * w) / l,
      b = ((x - u) * w) / l;
    face(paper, 0xbe925e, sheet(x - a, y - b, 0.012), sheet(u - a, v - b, 0.012), sheet(u + a, v + b, 0.012), sheet(x + a, y + b, 0.012));
  }
  line(0.114, 0.56, 0.114, 0.76);
  line(0.114, 0.56, 0.287, 0.56);
  line(0.287, 0.56, 0.294, 0.804);
  line(0.114, 0.76, 0.294, 0.804);
  line(0.204, 0.802, 0.211, 0.9);
  line(0.153, 0.855, 0.25, 0.851);
  for (let i = 0; i < 6; i++) line(0.395, 0.832 - i * 0.054, 0.78 - (i % 3) * 0.083, 0.832 - i * 0.054, 0.0027);
  for (let i = 0; i < 4; i++) line(0.142, 0.46 - i * 0.056, 0.543 + (i % 3) * 0.128, 0.46 - i * 0.056, 0.0027);
  for (const near of [true, false]) {
    const sleeve = (u, v, d, w, h) => loop(9, (a, b) => p(u + w * a, v + h * b, d + 0.13 * a));
    if (near) {
      const drape = [
        [
          [131, 274, 0.571],
          [168, 296, 0.657],
          [209, 314, 0.7],
          [226, 340, 0.733],
        ],
        [
          [87, 336, 0.52],
          [139, 333, 0.693],
          [175, 333, 0.748],
          [204, 336, 0.775],
        ],
        [
          [50, 408, 0.442],
          [83, 389, 0.659],
          [125, 364, 0.765],
          [174, 344, 0.804],
        ],
        [
          [55, 461, 0.451],
          [84, 457, 0.677],
          [103, 417, 0.777],
          [146, 396, 0.845],
        ],
        [
          [75, 504, 0.535],
          [94, 519, 0.69],
          [102, 512, 0.778],
          [122, 502, 0.848],
        ],
      ].map((row) => row.map((a) => p(...a)));
      for (let j = 1; j < drape.length; j++)
        band(paper, [j % 2 ? blue : slate, slate, j % 2 ? slate : blue], drape[j - 1], drape[j], false);
      const outer = [
        sleeve(138, 325, 0.32, 55, 42),
        sleeve(115, 390, 0.4, 61, 48),
        sleeve(113, 443, 0.41, 46, 70),
        sleeve(141, 412, 0.512, 35, 72),
        sleeve(166, 401, 0.567, 31, 70),
      ];
      loft(paper, [slate, blue, slate, lining], outer);
      const cuff = [
        [
          [213, 333, 0.803],
          [176, 336, 0.814],
          [142, 395, 0.878],
          [123, 507, 0.862],
          [89, 480, 0.486],
          [61, 418, 0.403],
          [96, 353, 0.43],
          [152, 342, 0.45],
        ],
        [
          [228, 337, 0.823],
          [193, 337, 0.834],
          [157, 398, 0.908],
          [137, 510, 0.884],
          [95, 494, 0.494],
          [70, 426, 0.398],
          [106, 355, 0.448],
          [163, 343, 0.461],
        ],
        [
          [228, 347, 0.712],
          [197, 354, 0.742],
          [170, 405, 0.832],
          [148, 481, 0.8],
          [101, 465, 0.674],
          [77, 421, 0.54],
          [109, 362, 0.44],
          [163, 354, 0.435],
        ],
      ].map((row) => row.map((a) => p(...a)));
      band(paper, [honey, gold, gold, bronze, bronze, bronze, gold, gold], cuff[0], cuff[1]);
      band(paper, bronze, cuff[1], cuff[2]);
      for (const v of [0, 0.33, 0.66]) {
        const a = mix(cuff[0][2], cuff[0][3], v),
          b = mix(cuff[0][2], cuff[0][3], v + 0.26);
        rod(paper, bronze, [a[0] - 0.026, a[1], a[2] + 0.017], [b[0] - 0.026, b[1], b[2] + 0.017], 0.003);
      }
      const silk = [
        [
          [192, 341, 0.739],
          [159, 404, 0.8],
          [143, 469, 0.79],
          [117, 441, 0.494],
          [121, 372, 0.456],
          [164, 346, 0.456],
        ],
        [
          [224, 342, 0.788],
          [183, 398, 0.875],
          [165, 460, 0.845],
          [144, 421, 0.688],
          [155, 376, 0.559],
          [184, 351, 0.587],
        ],
        [
          [251, 347, 0.897],
          [232, 385, 0.965],
          [226, 418, 0.929],
          [205, 402, 0.842],
          [216, 371, 0.78],
          [230, 352, 0.788],
        ],
      ].map((row) => row.map((a) => p(...a)));
      for (let i = 1; i < 3; i++) band(paper, [ivory, blush, sand, blush, ivory, ivory], silk[i - 1], silk[i]);
      const hand = [
        [
          [242, 349, 0.887],
          [228, 366, 0.955],
          [221, 406, 0.956],
          [242, 415, 0.903],
          [239, 390, 0.831],
        ],
        [
          [272, 344, 0.924],
          [272, 363, 0.997],
          [261, 398, 0.997],
          [239, 411, 0.953],
          [252, 372, 0.81],
        ],
        [
          [290, 354, 0.948],
          [282, 369, 1.02],
          [269, 397, 1.012],
          [262, 405, 0.973],
          [271, 374, 0.835],
        ],
      ].map((row) => row.map((a) => p(...a)));
      band(paper, [0xb5724c, 0x955936, walnut, walnut, walnut], hand[0], hand[1]);
      band(paper, [0x9b6040, 0x80462c, walnut, walnut, walnut], hand[1], hand[2]);
    } else {
      rod(chest, slate, [0.418, 1.236, 0.06], p(455, 346, 0.049), 0.134, 0.16, 8);
      rod(paper, ivory, p(455, 346, 0.049), p(470, 363, 0.282), 0.13, 0.069, 8);
      rod(paper, walnut, p(470, 356, 0.335), p(465, 378, 0.379), 0.071, 0.05, 8);
    }
    for (let j = 0; j < 3; j++) {
      const a = near ? p(268 - j * 7, 366 + j * 15, 1.006) : p(475 - j * 4, 349 + j * 10, 0.45);
      const b = near ? p(308 - j * 10, 373 + j * 15, 1.044) : p(456 - j * 6, 351 + j * 10, 0.498);
      const t = near ? 0.037 : 0.021;
      rod(paper, near ? 0x66402b : 0x774c33, a, mix(a, b, 0.8), t, t * 0.75, 7);
      rod(paper, walnut, mix(a, b, 0.8), b, t * 0.75, t * 0.27, 7);
    }
  }
}

export function makeDesk({ root, box, taper, part, finish }) {
  const rect = (color, xyz, size, yaw = 0) => box(root, color, xyz, size, [0, yaw, 0]);
  const place = (mesh) => {
    const { position, uv, color } = mesh.geometry.attributes;
    for (let i = 0; i < position.count; i++) {
      const x = position.getX(i),
        y = position.getY(i),
        z = position.getZ(i);
      if (mesh.name === "Desk") uv.setXY(i, (x + 0.892) / 1.784, (z + 0.356) / 0.712 + (y - 0.882) * 0.5);
      const glint = mesh.name !== "Desk" && x > 0.32 ? Math.max(0, Math.sin(23 * x + 17 * y + 7 * z)) ** 8 : 0;
      const shade = mesh.name === "Desk" ? 0.72 + 0.24 * y : 0.76 + 0.28 * Math.sin(13 * x + 5 * z + 2 * y);
      color.setXYZ(i, ...[color.getX(i), color.getY(i), color.getZ(i)].map((n) => Math.min(1, n * shade + 0.012 + glint * 0.37)));
    }
    mesh.position.set(0.16, 0, 1.22);
    mesh.rotation.y = 0.166;
  };
  for (const s of [-1, 1]) {
    for (const z of [-0.246, 0.246]) {
      rect(0x885334, [s * 0.77, 0.404, z], [0.124, 0.808, 0.124]);
      rect(0x613821, [s * 0.77, 0.735, z], [0.132, 0.074, 0.132]);
    }
    rect(0x925935, [s * 0.77, 0.192, 0], [0.076, 0.082, 0.49]);
    rect(0x784325, [0, 0.696, s * 0.267], [1.556, 0.144, 0.076]);
    rect(0x885033, [s * 0.773, 0.707, 0], [0.073, 0.132, 0.52]);
    taper(root, walnut, [s * 0.78, 0.692, 0.297], [s * 0.78, 0.692, 0.324], 0.016, 0.016, 6);
    for (const x of [0.11, 0.36, 0.55]) {
      rect(0x754429, [s * x, 0.818, 0.356], [0.095, 0.005, 0.003]);
      rect(0x945a38, [s * (x + 0.081), 0.789, 0.356], [0.04, 0.004, 0.004]);
    }
  }
  for (let j = 0; j < 3; j++) {
    const z = (j - 1) * 0.237;
    rect([0xb57844, 0xbc8047, 0xa86f40][j], [0, 0.824, z], [1.784, 0.117, 0.234]);
    rect(0xd9965e, [0, 0.881, z + 0.112], [1.774, 0.005, 0.009]);
    for (const s of [-1, 1]) {
      taper(root, walnut, [s * 0.77, 0.881, z], [s * 0.77, 0.89, z], 0.014, 0.014, 6);
      rect(0x80512f, [s * 0.894, 0.826, z + 0.037], [0.004, 0.007, 0.115]);
    }
  }
  place(finish("Desk", false));
  for (let i = 0; i < 2; i++) {
    const x = -0.268 + i * 0.035,
      y = 0.942 + i * 0.121,
      z = 0.073 - i * 0.038;
    const angle = -0.077 + i * 0.175;
    const book = (color, dx, dy, dz, w, h, d) =>
      rect(
        color,
        [x + dx * Math.cos(angle) + dz * Math.sin(angle), y + dy, z + dz * Math.cos(angle) - dx * Math.sin(angle)],
        [w, h, d],
        angle,
      );
    const leather = i ? 0x1e526f : 0x26565d;
    for (const s of [-1, 1]) book(leather, 0, s * 0.048, 0, 0.47, 0.022, 0.352);
    book(0xf2d59f, 0, 0, 0, 0.448, 0.08, 0.329);
    book(leather, 0, 0, 0.156, 0.468, 0.096, 0.048);
    for (const end of [-0.205, -0.161, 0.161, 0.205]) book(gold, end, 0, 0.157, 0.013, 0.115, 0.055);
    for (const v of [-0.021, -0.003, 0.019]) book(0xe2bd89, -0.224, v, 0, 0.003, 0.004, 0.302);
    book(honey, -0.079, 0.061, 0.066, 0.079, 0.003, 0.012);
    book(honey, -0.052, 0.061, 0.046, 0.011, 0.003, 0.06);
    book(0xd6ae77, 0, -0.018, -0.165, 0.438, 0.004, 0.002);
    if (!i) book(honey, -0.26, -0.024, 0.048, 0.099, 0.007, 0.053);
  }
  const center = [0.735, 1.429, -0.018];
  const ring = (r, w, rotation) => part(root, 0x956121, new TorusGeometry(r, w, 5, 24), center, rotation);
  ring(0.26, 0.017, [Math.PI / 2, 0, 0]);
  part(root, 0xd3993a, new CylinderGeometry(0.024, 0.024, 0.61, 8), center);
  for (const [bottom, top, y, r] of [
    [0.18, 0.18, 0.906, 0.046],
    [0.154, 0.116, 0.945, 0.045],
    [0.097, 0.048, 0.993, 0.062],
    [0.048, 0.04, 1.086, 0.149],
    [0.072, 0.063, 1.134, 0.033],
    [0.034, 0.057, 1.171, 0.052],
    [0.037, 0.05, 1.707, 0.039],
    [0.052, 0.005, 1.757, 0.061],
  ]) {
    part(root, y < 1 ? 0x9a6322 : 0xab7028, new CylinderGeometry(top, bottom, r, 8), [center[0], y, center[2]]);
  }
  const stand = finish("Scroll", false);
  place(stand);
  function rotor(name) {
    const mesh = finish(name, false);
    place(mesh);
    mesh.geometry.translate(-center[0], -center[1], -center[2]);
    mesh.position.set(...center);
    mesh.rotation.set(0, 0, 0);
    stand.add(mesh);
  }
  for (const angle of [0, 0.86, 1.69, 2.43]) ring(0.235, 0.01, [0, angle, 0]);
  rotor("Meridians");
  ring(0.127, 0.009, [0, 0.38, 0]);
  rotor("InnerRing");
}
