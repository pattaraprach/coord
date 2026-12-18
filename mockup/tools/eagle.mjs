import { Color } from "three";
import { eagleRoute } from "../src/world/eagle-route.ts";
import { meshTools } from "./mesh.mjs";

const snow = 0xfbf5ef,
  pearl = 0xf4e8e0,
  cream = 0xead8c6,
  shell = 0xd5bbaa,
  ash = 0xb99b8b;
const umber = 0x513a34,
  sienna = 0x62463e,
  nut = 0x724c3f,
  dusk = 0x392c2c,
  shadow = 0x251e21;
const teal = 0x27536c,
  ocean = 0x1d4055,
  ink = 0x162e42,
  blue = 0x386781;
const gold = 0xe3a446,
  bright = 0xffce6b,
  brass = 0xb8752e,
  bronze = 0x824823;
const mix = (a, b, t) => a.map((v, i) => v + t * (b[i] - v));
const yaw = 0.74,
  scale = 272.89;
const dx = Math.cos(yaw),
  dz = Math.sin(yaw);
const originX = 389.78,
  originY = 638.54;
const grade = Math.sin(0.295) * scale,
  rise = Math.cos(0.295) * scale;

const vector = (a, b) => a.map((x, i) => x - b[i]);

export function makeEagle({ root, chest, joint, bones, positions, indices, colors, joints, weights, uv }) {
  const pivot = [0, 1.57, 0.045];
  const head = joint("EagleHead", chest, ...vector(pivot, [0, 0.45, 0]));
  const wingP = [-0.49, 1.368, 0.02],
    wingS = [0.49, 1.368, 0.02];
  const elbowP = [-0.735, 0.987, 0.058],
    elbowS = [0.735, 0.987, 0.058];
  const left = joint("EagleWing", chest, ...vector(wingP, [0, 0.45, 0]));
  const right = joint("EagleArm", chest, ...vector(wingS, [0, 0.45, 0]));
  const hand = joint("EagleHand", left, ...vector(elbowP, wingP));
  const tip = joint("EagleTip", right, ...vector(elbowS, wingS));
  const cape = joint("EagleCape", chest, 0, 0.96, -0.245);
  const shoulder = joint("EagleMantle", chest, 0.354, 1.071, 0.098);
  const feet = [joint("EagleLeftFoot", root, -0.303, 0, 0.083), joint("EagleRightFoot", root, 0.273, 0, 0.081)];
  const cache = new Map();
  const parent = new Map([
    [head, chest],
    [left, chest],
    [right, chest],
    [chest, root],
    [cape, chest],
    [shoulder, chest],
    ...feet.map((foot) => [foot, root]),
  ]);
  function vertex(bone, tint, pos) {
    const key = [bone.name, tint, ...pos].join();
    if (cache.has(key)) return cache.get(key);
    const id = positions.length / 3;
    const [localX, y, z] = pos,
      x = -Math.abs(localX),
      d = z * dx - x * dz;
    const u = originX + scale * (x * dx + z * dz),
      v = originY - y * rise + d * grade;
    const eye = bone.name.endsWith("Eye");
    // The second half of the atlas is the outside of the cloak, viewed from behind.
    if (bone === cape && tint === teal) uv.push(0.75 - localX * 0.26, (1.71 - y) / 1.56);
    else uv.push(eye ? 0.025 : u / 1500, eye ? 0.05 : v / 750);
    const metal = [gold, bright, brass, bronze].includes(tint);
    const glint = metal ? 0.22 * Math.max(0, Math.sin(0.074 * u + 0.029 * v)) ** 7 : 0;
    const rim = Math.max(0, 1 - u / 395) * Math.max(0, 1 - v / 553);
    const rgba = new Color(tint).toArray();
    const light = 0.75 + 0.24 * Math.min(1, y * 0.85) + 0.11 * d + 0.51 * rim + (feet.includes(bone) && y < 0.224 ? 0.16 : 0);
    if (bone === head && tint !== snow && rgba[0] > 0.56 && rgba[2] > 0.3) {
      rgba[0] = 0.76 * rgba[0] + 0.192;
      rgba[1] = 0.73 * rgba[1] + 0.186;
      rgba[2] = 0.74 * rgba[2] + 0.171;
    }
    colors.push(...rgba.map((n) => Math.min(255, Math.round(255 * (eye ? n : n * light + 0.009 + rim * 0.074 + glint)))));
    positions.push(...pos);
    let bend = 0;
    if (feet.includes(bone)) bend = (y - 0.24) / 0.54;
    if (bone === head) bend = (1.815 - y) / 0.309;
    if (bone === chest) bend = (0.93 - y) / 0.51;
    if (bone === left || bone === right) bend = (y - 1.09) / 0.272;
    if (bone === shoulder) bend = 1 - (localX - 0.23) / 0.46;
    if (bone === cape) bend = (y - 0.63) / 0.71;
    bend = Math.min(1, Math.max(0, bend));
    joints.push(bend === 1 ? 0 : bones.indexOf(bone), bend ? bones.indexOf(parent.get(bone)) : 0, 0, 0);
    weights.push(1 - bend, bend, 0, 0);
    cache.set(key, id);
    return id;
  }
  const { face, band, loft, loop, rod } = meshTools(vertex, indices);
  const sides = [-1, 1];
  const reflect = ([x, y, z]) => [-x, y, z];
  const ring = (half) => [...half, ...half.slice(1, -1).reverse().map(reflect)];
  const mirror = (side) => (x, y, z) => [x * side, y, z];
  function plume(bone, palette, top, l, point, r, ridge) {
    face(bone, palette[0], top, l, ridge);
    face(bone, palette[1], l, point, ridge);
    face(bone, palette[2], point, r, ridge);
    face(bone, palette[3], r, top, ridge);
    face(bone, palette[2], top, r, point, l);
  }

  // The forehead, cheek and throat share the same cross sections on both sides.
  const skull = [
    [
      [0, 2.266, 0.16],
      [0.128, 2.25, 0.108],
      [0.144, 2.237, 0.026],
      [0.13, 2.222, -0.045],
      [0.081, 2.211, -0.121],
      [0, 2.204, -0.14],
    ],
    [
      [0, 2.197, 0.536],
      [0.225, 2.216, 0.41],
      [0.342, 2.195, 0.239],
      [0.34, 2.159, 0.023],
      [0.206, 2.122, -0.19],
      [0, 2.122, -0.227],
    ],
    [
      [0, 2.079, 0.535],
      [0.224, 2.092, 0.413],
      [0.335, 2.06, 0.248],
      [0.352, 2.022, 0.041],
      [0.264, 2.01, -0.2],
      [0, 2.001, -0.304],
    ],
    [
      [0, 1.905, 0.508],
      [0.23, 1.933, 0.435],
      [0.337, 1.93, 0.227],
      [0.354, 1.883, 0.018],
      [0.251, 1.858, -0.249],
      [0, 1.843, -0.33],
    ],
    [
      [0, 1.7, 0.528],
      [0.221, 1.691, 0.433],
      [0.315, 1.686, 0.208],
      [0.318, 1.644, 0.015],
      [0.241, 1.652, -0.229],
      [0, 1.631, -0.304],
    ],
    [
      [0, 1.451, 0.511],
      [0.181, 1.422, 0.41],
      [0.314, 1.445, 0.194],
      [0.322, 1.445, 0.011],
      [0.238, 1.422, -0.163],
      [0, 1.418, -0.231],
    ],
  ].map(ring);
  const paired = (...half) => [...half, ...half.slice().reverse()];
  const headPaint = [
    paired(snow, pearl, snow, cream, pearl),
    paired(pearl, cream, shell, cream, cream),
    paired(cream, pearl, cream, shell, shell),
    paired(pearl, cream, shell, cream, ash),
    paired(shell, shell, cream, ash, ash),
  ];
  for (let i = 0; i < headPaint.length; i++) band(head, headPaint[i], skull[i], skull[i + 1]);
  for (let i = 0; i < skull[0].length; i++)
    face(head, i % 3 === 1 ? pearl : snow, [0, 2.3, 0.07], skull[0][i], skull[0][(i + 1) % skull[0].length]);
  face(head, shell, ...skull.at(-1));

  for (const side of sides) {
    const p = mirror(side);
    const eyeCenter = p(0.279, 2.12, 0.388);
    const eye = joint(side < 0 ? "EagleLeftEye" : "EagleRightEye", head, ...vector(eyeCenter, pivot));
    const onEye = (a, b, d) => p(0.279 + a * 0.57 + d * 0.82, 2.12 + b, 0.388 - a * 0.82 + d * 0.57);
    const iris = (r, d) => loop(16, (a, b) => onEye(a * r, Math.min(b * r * 0.99, 0.045 + 0.28 * a * r), d));
    const socket = iris(0.098, -0.005);
    band(head, [cream, cream, shell, cream, pearl, pearl, shell, cream], iris(0.16, -0.061), socket);
    face(head, cream, ...socket);
    band(eye, 0x563322, iris(0.098, -0.005), iris(0.094, 0.001));
    band(eye, 0x442719, iris(0.094, 0.001), iris(0.087, 0.008));
    band(eye, [0x965319, 0x7b3913, 0x814813, 0x874416, 0xa25712, 0xd88514, 0xffbb33, 0xffce60], iris(0.087, 0.008), iris(0.053, 0.012));
    face(eye, 0x080508, ...iris(0.054, 0.014));
    face(eye, snow, ...loop(7, (a, b) => onEye(-0.011 + 0.012 * a, 0.011 + 0.012 * b, 0.017)));
    const ridge = p(0.111, 2.183, 0.537),
      arch = p(0.341, 2.224, 0.322),
      ear = p(0.422, 2.197, 0.083);
    const lid = [onEye(-0.126, 0.008, 0.022), onEye(-0.024, 0.041, 0.024), onEye(0.091, 0.068, 0.023), p(0.365, 2.188, 0.204)];
    const lip = lid.map(([x, y, z]) => [x, y - 0.021, z]);
    const crown = [ridge, arch, ear, p(0.365, 2.217, 0.036)];
    const root = [p(0.132, 2.127, 0.459), p(0.218, 2.176, 0.354), p(0.286, 2.156, 0.208), p(0.329, 2.147, 0.065)];
    band(head, [0x23191d, 0x341c19, 0x6e493c], lid, lip, false);
    band(head, [ash, shell, cream], root, lip, false);
    band(head, [pearl, cream, shell], lid, crown, false);
    band(head, [pearl, snow, cream], crown, root, false);
    face(head, snow, [0, 2.266, 0.16], arch, ridge, [0, 2.197, 0.536]);
    face(head, pearl, [0, 2.266, 0.16], ear, arch);
    face(head, cream, ear, p(0.422, 2.143, 0.081), lid[3], lid[2], arch);
    face(head, cream, root[0], ridge, lid[0], lip[0]);
    face(head, pearl, lid[3], lip[3], root[3], crown[3]);
    const plumage = [snow, pearl, cream, pearl];
    plume(head, plumage, p(0.33, 2.14, 0.22), p(0.385, 2.004, 0.17), p(0.412, 1.825, -0.07), p(0.321, 1.92, 0.035), p(0.417, 1.988, 0.099));
    plume(
      head,
      plumage,
      p(0.325, 2.053, 0.257),
      p(0.302, 1.926, 0.316),
      p(0.395, 1.755, 0.054),
      p(0.376, 1.932, 0.13),
      p(0.397, 1.95, 0.241),
    );
    plume(
      head,
      [pearl, cream, shell, snow],
      p(0.303, 2.041, 0.355),
      p(0.265, 1.917, 0.426),
      p(0.371, 1.74, 0.217),
      p(0.37, 1.915, 0.244),
      p(0.37, 1.927, 0.351),
    );
    plume(
      head,
      plumage,
      p(0.234, 1.977, 0.436),
      p(0.139, 1.864, 0.495),
      p(0.235, 1.671, 0.43),
      p(0.273, 1.849, 0.365),
      p(0.251, 1.856, 0.459),
    );
    plume(
      head,
      [cream, pearl, snow, pearl],
      p(0.31, 2.094, -0.03),
      p(0.34, 1.923, 0.03),
      p(0.378, 1.756, -0.202),
      p(0.288, 1.933, -0.21),
      p(0.369, 1.976, -0.123),
    );
    plume(
      head,
      [pearl, cream, shell, pearl],
      p(0.2, 2.125, -0.152),
      p(0.305, 1.974, -0.17),
      p(0.289, 1.709, -0.306),
      p(0.12, 1.895, -0.293),
      p(0.224, 1.928, -0.297),
    );
    plume(
      head,
      plumage,
      p(0.078, 2.105, -0.218),
      p(0.163, 1.917, -0.263),
      p(0.118, 1.662, -0.397),
      p(0.003, 1.904, -0.312),
      p(0.104, 1.925, -0.354),
    );
  }
  plume(
    head,
    [cream, pearl, cream, snow],
    [0, 2.069, -0.233],
    [-0.087, 1.936, -0.314],
    [0, 1.72, -0.423],
    [0.087, 1.936, -0.314],
    [0, 1.915, -0.382],
  );

  // The upper bill curls over the lower mandible. Both meet at a dark mouth line.
  const upper = [
    [
      [0, 2.187, 0.487],
      [0.142, 2.13, 0.444],
      [0.158, 2.017, 0.448],
      [0, 2.009, 0.429],
    ],
    [
      [0, 2.188, 0.568],
      [0.114, 2.126, 0.594],
      [0.171, 2.031, 0.566],
      [0, 2.02, 0.583],
    ],
    [
      [0, 2.126, 0.733],
      [0.094, 2.082, 0.717],
      [0.128, 2.026, 0.68],
      [0, 2.021, 0.703],
    ],
    [
      [0, 2.049, 0.794],
      [0.055, 2.035, 0.778],
      [0.073, 2.013, 0.725],
      [0, 2.018, 0.704],
    ],
    [
      [0, 1.916, 0.795],
      [0.013, 1.913, 0.788],
      [0.018, 1.922, 0.777],
      [0, 1.923, 0.772],
    ],
  ].map(ring);
  for (let i = 1; i < upper.length; i++) band(head, paired(i < 3 ? 0xffbf3e : 0xffac19, 0xf59817, 0x934011), upper[i - 1], upper[i]);
  face(head, 0xba670d, ...upper.at(-1));
  const jaw = (w, y, z) =>
    ring([
      [0, y + 0.008, z],
      [w, y, z - 0.012],
      [w * 0.72, y - 0.034, z - 0.02],
      [0, y - 0.077, z - 0.019],
    ]);
  loft(head, [0xd78010, 0xc36e11, 0xe5870e], [jaw(0.14, 2.004, 0.447), jaw(0.154, 1.995, 0.55), jaw(0.095, 1.992, 0.676)]);
  for (const side of sides) {
    const p = mirror(side);
    face(
      head,
      0x532715,
      p(0.154, 2.018, 0.456),
      p(0.182, 2.03, 0.558),
      p(0.134, 2.024, 0.68),
      p(0.071, 2.011, 0.732),
      p(0.105, 1.985, 0.665),
      p(0.16, 1.991, 0.541),
    );
    const nostril = (r, d) =>
      loop(10, (a, b) => {
        const along = 0.425 + 0.228 * a * r,
          across = 0.294 + 0.141 * b * r;
        const [x, y, z] = mix(mix(upper[1][0], upper[1][1], along / (1 - across)), upper[2][1], across);
        return p(x + d * 0.52, y + d, z + d * 0.32);
      });
    face(head, 0xcd7510, ...nostril(1, 0.002));
    face(head, 0x653514, ...nostril(0.7, 0.0035));
  }
  const torso = [
    [
      [0, 0.583, 0.212],
      [0.182, 0.568, 0.153],
      [0.287, 0.51, 0.088],
      [0.318, 0.55, -0.01],
      [0.226, 0.495, -0.178],
      [0, 0.472, -0.207],
    ],
    [
      [0, 0.683, 0.383],
      [0.252, 0.669, 0.31],
      [0.408, 0.725, 0.177],
      [0.434, 0.734, -0.024],
      [0.331, 0.692, -0.302],
      [0, 0.68, -0.39],
    ],
    [
      [0, 1.013, 0.491],
      [0.256, 1.01, 0.425],
      [0.418, 1.01, 0.254],
      [0.498, 0.997, -0.018],
      [0.363, 1.02, -0.342],
      [0, 1.02, -0.407],
    ],
    [
      [0, 1.372, 0.456],
      [0.294, 1.365, 0.383],
      [0.45, 1.402, 0.215],
      [0.494, 1.371, -0.026],
      [0.341, 1.426, -0.275],
      [0, 1.434, -0.384],
    ],
    [
      [0, 1.704, 0.353],
      [0.207, 1.69, 0.282],
      [0.298, 1.691, 0.156],
      [0.353, 1.658, -0.024],
      [0.253, 1.642, -0.224],
      [0, 1.676, -0.273],
    ],
  ].map(ring);
  loft(chest, [ash, cream, pearl, cream], torso);

  for (const side of sides) {
    const p = mirror(side);
    const vest = [
      [
        p(0.058, 1.461, 0.484),
        p(0.274, 1.45, 0.455),
        p(0.464, 1.397, 0.286),
        p(0.518, 1.421, -0.07),
        p(0.388, 1.393, -0.33),
        p(0, 1.389, -0.422),
      ],
      [
        p(0.078, 1.173, 0.534),
        p(0.284, 1.144, 0.476),
        p(0.457, 1.17, 0.296),
        p(0.531, 1.145, -0.037),
        p(0.375, 1.148, -0.369),
        p(0, 1.151, -0.446),
      ],
      [
        p(0.126, 0.991, 0.514),
        p(0.285, 0.885, 0.434),
        p(0.451, 0.881, 0.263),
        p(0.534, 0.944, -0.052),
        p(0.388, 0.943, -0.373),
        p(0, 0.967, -0.444),
      ],
      [
        p(0.213, 0.857, 0.424),
        p(0.331, 0.773, 0.347),
        p(0.461, 0.768, 0.217),
        p(0.497, 0.827, -0.054),
        p(0.371, 0.838, -0.354),
        p(0, 0.846, -0.416),
      ],
    ];
    for (let i = 1; i < vest.length; i++) band(chest, [0x574445, 0x483636, dusk, shadow, dusk], vest[i - 1], vest[i], false);
    const opening = vest.map((r) => r[0]);
    band(
      chest,
      brass,
      opening,
      opening.map(([x, y, z]) => [x + side * 0.021, y, z + 0.006]),
      false,
    );
    band(
      chest,
      shadow,
      opening,
      opening.map(([x, y, z]) => [x, y, z - 0.109]),
      false,
    );
    band(
      chest,
      dusk,
      opening.map(([x, y, z]) => [x, y, z - 0.109]),
      vest.map((r) => r[1]),
      false,
    );
    const hem = vest.at(-1);
    band(
      chest,
      [gold, brass, bronze, bronze, bronze],
      hem,
      hem.map(([x, y, z]) => [x, y - 0.029, z]),
      false,
    );
    band(
      chest,
      shadow,
      hem.map(([x, y, z]) => [x, y - 0.029, z]),
      hem.map(([x, y, z]) => [x * 0.7, y + 0.052, z * 0.55]),
      false,
    );
    for (const [y, x, z] of [
      [1.256, 0.122, 0.514],
      [1.115, 0.133, 0.528],
      [0.987, 0.153, 0.505],
    ]) {
      rod(chest, brass, p(x, y, z - 0.044), p(x, y, z + 0.013), 0.021, 0.021, 8);
      rod(chest, bright, p(x, y, z + 0.013), p(x, y, z + 0.018), 0.016, 0.011, 8);
    }
  }

  // A continuous folded cloak with a shorter lining, a raised hem and two gold selvedges.
  const sweep = (half) => [...half.slice(1).reverse().map(reflect), ...half];
  const mantle = [
    [
      [0, 1.65, -0.362],
      [0.193, 1.636, -0.312],
      [0.336, 1.589, -0.21],
      [0.411, 1.563, -0.12],
      [0.426, 1.529, -0.056],
    ],
    [
      [0, 1.186, -0.652],
      [0.318, 1.17, -0.621],
      [0.547, 1.171, -0.511],
      [0.694, 1.146, -0.361],
      [0.728, 1.119, -0.195],
    ],
    [
      [0, 0.663, -0.814],
      [0.337, 0.669, -0.754],
      [0.611, 0.704, -0.687],
      [0.779, 0.714, -0.553],
      [0.839, 0.749, -0.336],
    ],
    [
      [0, 0.204, -0.89],
      [0.386, 0.232, -0.817],
      [0.698, 0.247, -0.746],
      [0.832, 0.247, -0.511],
      [0.892, 0.242, -0.311],
    ],
    [
      [0, 0.141, -0.893],
      [0.386, 0.168, -0.823],
      [0.692, 0.185, -0.746],
      [0.836, 0.182, -0.511],
      [0.895, 0.179, -0.312],
    ],
  ].map(sweep);
  const lining = mantle.map((section) => section.map(([x, y, z]) => [x * 0.963, y + 0.009, z + 0.043]));
  for (let i = 1; i < mantle.length; i++) {
    band(cape, i === 4 ? paired(brass, gold, bronze, brass) : teal, mantle[i - 1], mantle[i], false);
    band(cape, paired(dusk, shadow, dusk, shadow), lining[i], lining[i - 1], false);
  }
  band(cape, bronze, mantle[4], lining[4], false);
  band(cape, ink, lining[0], mantle[0], false);
  for (const idx of [0, 8])
    band(
      cape,
      gold,
      mantle.map((r) => r[idx]),
      lining.map((r) => r[idx]),
      false,
    );

  for (const side of sides) {
    const p = mirror(side);
    for (let i = 0; i < 4; i++) {
      const x = 0.501 + i * 0.081,
        y = 0.205 + 0.032 * i;
      plume(
        cape,
        [dusk, shadow, dusk, umber],
        p(x, 0.931, -0.218),
        p(x + 0.12, 0.561, -0.231),
        p(x + 0.061, y, -0.39),
        p(x - 0.084, 0.371, -0.353),
        p(x, 0.554, -0.124),
      );
    }
  }
  const collar = [
    [
      [0, 1.498, 0.543],
      [0.214, 1.552, 0.479],
      [0.369, 1.696, 0.273],
      [0.405, 1.771, 0.011],
      [0.307, 1.795, -0.285],
      [0, 1.782, -0.417],
    ],
    [
      [0, 1.456, 0.567],
      [0.229, 1.525, 0.495],
      [0.386, 1.67, 0.289],
      [0.44, 1.755, 0.012],
      [0.327, 1.766, -0.308],
      [0, 1.749, -0.444],
    ],
    [
      [0, 1.397, 0.583],
      [0.235, 1.476, 0.521],
      [0.482, 1.608, 0.346],
      [0.617, 1.621, 0.024],
      [0.466, 1.594, -0.472],
      [0, 1.552, -0.581],
    ],
    [
      [0, 1.372, 0.589],
      [0.237, 1.438, 0.533],
      [0.525, 1.562, 0.375],
      [0.684, 1.523, 0.014],
      [0.576, 1.461, -0.528],
      [0, 1.411, -0.653],
    ],
    [
      [0, 1.321, 0.589],
      [0.213, 1.362, 0.555],
      [0.543, 1.497, 0.384],
      [0.707, 1.484, 0.012],
      [0.564, 1.403, -0.53],
      [0, 1.363, -0.669],
    ],
  ].map(ring);
  band(shoulder, paired(bright, gold, bright, gold, brass), collar[0], collar[1]);
  band(shoulder, paired(teal, blue, teal, blue, teal), collar[1], collar[2]);
  band(shoulder, paired(ocean, teal, blue, teal, ocean), collar[2], collar[3]);
  band(shoulder, ink, collar[3], collar[4]);
  band(
    shoulder,
    ink,
    collar[0],
    collar[0].map(([x, y, z]) => [x * 0.65, y - 0.05, z * 0.61]),
  );
  const shoulders = [
    [
      [0, 1.399, 0.563],
      [0.215, 1.447, 0.536],
      [0.526, 1.555, 0.368],
      [0.67, 1.526, 0.015],
      [0.531, 1.442, -0.521],
      [0, 1.41, -0.628],
    ],
    [
      [0, 1.347, 0.552],
      [0.26, 1.391, 0.538],
      [0.603, 1.363, 0.393],
      [0.798, 1.318, -0.018],
      [0.632, 1.294, -0.582],
      [0, 1.273, -0.715],
    ],
    [
      [0, 1.323, 0.538],
      [0.242, 1.386, 0.548],
      [0.64, 1.33, 0.422],
      [0.938, 1.143, -0.042],
      [0.713, 1.172, -0.618],
      [0, 1.143, -0.77],
    ],
    [
      [0, 1.28, 0.536],
      [0.237, 1.337, 0.557],
      [0.65, 1.27, 0.423],
      [0.952, 1.099, -0.047],
      [0.717, 1.124, -0.623],
      [0, 1.087, -0.793],
    ],
    [
      [0, 1.26, 0.511],
      [0.218, 1.303, 0.519],
      [0.626, 1.233, 0.386],
      [0.917, 1.068, -0.066],
      [0.692, 1.087, -0.58],
      [0, 1.068, -0.733],
    ],
  ].map(ring);
  band(shoulder, paired(ink, ocean, teal, ocean, teal), shoulders[0], shoulders[1]);
  band(shoulder, paired(ocean, teal, blue, teal, blue), shoulders[1], shoulders[2]);
  band(shoulder, paired(gold, bright, gold, brass, gold), shoulders[2], shoulders[3]);
  band(shoulder, paired(brass, bronze, bronze, dusk, bronze), shoulders[3], shoulders[4]);
  band(
    shoulder,
    ink,
    shoulders[4],
    shoulders[4].map(([x, y, z]) => [x * 0.61, y + 0.026, z * 0.66]),
  );
  for (const side of sides) {
    const p = mirror(side);
    const seal = (r, d) => loop(12, (a, b) => p(0.196 + a * r, 1.397 + b * r, 0.57 - 0.237 * a * r + d));
    band(shoulder, bronze, seal(0.06, -0.066), seal(0.06, 0.008));
    band(shoulder, [bright, gold, brass, gold, bright, brass], seal(0.06, 0.008), seal(0.043, 0.012));
    face(shoulder, teal, ...seal(0.043, 0.012));
    face(shoulder, bright, p(0.184, 1.383, 0.59), p(0.193, 1.409, 0.588), p(0.211, 1.415, 0.585), p(0.204, 1.393, 0.585));
    for (const i of [1, 2]) {
      const a = mix(shoulders[2][i], shoulders[1][i], 0.21),
        b = mix(shoulders[2][i + 1], shoulders[1][i + 1], 0.21);
      const edge = (t) => {
        const [x, y, z] = mix(a, b, t);
        return p(x + 0.003, y + 0.003, z + 0.003);
      };
      rod(shoulder, gold, edge(0.17), edge(0.52), 0.006, 0.004, 5);
    }
  }
  const tie = [
    [
      [-0.085, 1.417, 0.599],
      [0, 1.412, 0.627],
      [0.085, 1.417, 0.599],
    ],
    [
      [-0.114, 1.035, 0.55],
      [0, 0.969, 0.586],
      [0.114, 1.035, 0.55],
    ],
    [
      [-0.115, 1.001, 0.546],
      [0, 0.922, 0.581],
      [0.115, 1.001, 0.546],
    ],
  ];
  band(chest, [teal, ocean], tie[0], tie[1], false);
  band(chest, [gold, brass], tie[1], tie[2], false);
  for (const i of [0, 2]) {
    const edge = tie.map((r) => r[i]);
    band(
      chest,
      gold,
      edge,
      edge.map(([x, y, z]) => [x + (i ? 1 : -1) * 0.015, y, z + 0.002]),
      false,
    );
    band(
      chest,
      ink,
      edge,
      edge.map(([x, y, z]) => [x, y, z - 0.075]),
      false,
    );
  }
  face(chest, bright, [0, 1.323, 0.626], [-0.015, 1.081, 0.609], [0, 1.044, 0.607], [0.015, 1.081, 0.609]);
  const silkBack = tie.map((row) => row.map(([x, y, z]) => [x, y, z - 0.075]));
  band(chest, ocean, silkBack[0], silkBack[1], false);
  band(chest, ink, silkBack[1], silkBack[2], false);
  band(chest, brass, tie[2], silkBack[2], false);
  const medallion = (r, z) => loop(6, (a, b) => [r * b, 1.405 + 1.13 * r * a, z]);
  band(chest, brass, medallion(0.098, 0.551), medallion(0.098, 0.627));
  band(chest, [bright, gold, brass, bronze, brass, gold], medallion(0.098, 0.627), medallion(0.064, 0.662));
  band(chest, bronze, medallion(0.064, 0.662), medallion(0.046, 0.671));
  face(chest, snow, ...medallion(0.046, 0.671));
  for (const side of sides) {
    const p = mirror(side);
    const arm = side === -1 ? left : right;
    const wrist = side === -1 ? hand : tip;
    const section = (x, y, z, w, d, slope = 0) => loop(9, (a, b) => p(x + w * a, y + slope * b, z + d * b));
    const upper = [
      section(0.49, 1.414, 0.017, 0.12, 0.153),
      section(0.572, 1.274, 0.015, 0.201, 0.235),
      section(0.701, 1.101, 0.033, 0.217, 0.226),
      section(0.784, 0.974, 0.049, 0.172, 0.18),
      section(0.784, 0.914, 0.091, 0.131, 0.154),
    ];
    loft(arm, [dusk, umber, sienna, umber], upper);
    const lower = [
      section(0.77, 1.103, 0.048, 0.103, 0.127, 0.067),
      section(0.794, 0.989, 0.084, 0.191, 0.194, 0.09),
      section(0.696, 0.847, 0.209, 0.161, 0.169, 0.087),
      section(0.59, 0.756, 0.321, 0.125, 0.133, 0.068),
      section(0.557, 0.696, 0.364, 0.099, 0.105, 0.061),
    ];
    loft(wrist, [umber, sienna, umber, dusk], lower);
    for (let i = 0; i < 5; i++) {
      const z = -0.111 + i * 0.074;
      const x = 0.984 - 0.027 * Math.abs(i - 2);
      const y = 0.807 + 0.028 * (2 - i);
      plume(
        wrist,
        [sienna, umber, 0x56372f, nut],
        p(x - 0.072, 1.041, z),
        p(x - 0.067, 0.934, z - 0.074),
        p(x - 0.168, y - 0.12, z + 0.129),
        p(x - 0.089, 0.876, z + 0.073),
        p(x - 0.018, 0.907, z + 0.013),
      );
    }
    for (let i = 0; i < 4; i++) {
      const x = 0.716 - i * 0.067;
      const a = p(x - 0.035, 0.808, 0.274 + i * 0.018),
        b = p(x - 0.16, 0.537 + i * 0.026, 0.405 + i * 0.01);
      rod(wrist, i % 2 ? 0x604034 : 0x754836, a, mix(a, b, 0.72), 0.059, 0.046, 7);
      rod(wrist, 0x412c28, mix(a, b, 0.72), b, 0.046, 0.012, 7);
    }
  }
  for (const near of [true, false]) {
    const foot = feet[near ? 0 : 1];
    const { x, z } = foot.position;
    const leg = (y, w, depth, drift) => loop(8, (a, b) => [x + drift + w * a, y, z + b * depth]);
    loft(
      foot,
      [brass, 0xe59e29, brass],
      [
        leg(0.02, 0.082, 0.077, 0),
        leg(0.088, 0.07, 0.069, 0),
        leg(0.276, 0.062, 0.067, near ? 0.023 : 0),
        leg(0.348, 0.071, 0.077, near ? 0.032 : 0),
      ],
    );
    for (let j = -1; j <= 1; j++) {
      const toe = (v, w, h, base) =>
        [
          [-0.78, 0],
          [-1, 0.58],
          [-0.62, 0.95],
          [0.48, 1],
          [1, 0.66],
          [0.85, 0],
        ].map(([u, t]) => [x + u * w + j * (0.07 + 0.23 * v), t * h, base + z]);
      const length = 0.392 - j * 0.022 - Math.abs(j) * 0.026;
      loft(
        foot,
        [0xc07b1e, 0xf4af34, 0xffbd3f, 0xe99a1b],
        [
          toe(0, 0.05, 0.078, -0.041),
          toe(0.05, 0.052, 0.111, 0.038),
          toe(0.28, 0.059, 0.092, length - 0.081),
          toe(0.32, 0.05, 0.082, length - 0.032),
          toe(0.345, 0.039, 0.017, length),
        ],
      );
    }
    loft(
      foot,
      [ash, cream, cream, pearl],
      [
        leg(0.215, 0.12, 0.117, 0),
        leg(0.22, 0.151, 0.151, 0),
        leg(0.406, 0.159, 0.17, near ? 0.032 : -0.028),
        leg(0.597, 0.169, 0.183, near ? 0.081 : -0.052),
        leg(0.812, 0.189, 0.173, near ? 0.086 : -0.073),
      ],
    );
  }
}

export function eagleClips(clip) {
  const patrol = eagleRoute(yaw);
  const breeze = [
    [0, 0.012, 0.008],
    [0.027, -0.019, 0.018],
    [0.046, -0.028, 0.025],
    [0.016, 0.005, 0.009],
    [0, 0.012, 0.008],
  ];
  return [
    clip("eagle-patrol", patrol.duration, patrol.keys),
    clip("eagle-idle", 6.8, {
      Chest: [[0], [-0.018], [0], [-0.022], [0]],
      EagleHead: [[0], [-0.028, 0.047], [0.027, 0.113], [0.041, 0.121], [0, -0.086], [-0.054, -0.129], [-0.027, -0.1], [0]],
      EagleCape: breeze,
      EagleWing: [0, -0.022, 0.023, 0],
      blink: [
        [0, 1],
        [1.47, 1],
        [1.56, 0.09],
        [1.67, 1],
        [4.92, 1],
        [5, 0.09],
        [5.13, 1],
        [6.8, 1],
      ],
    }),
    clip("eagle-working", 5.4, {
      Chest: [[0], [0.023], [0.036], [0.025], [0.009], [0]],
      EagleHead: [
        [0.022],
        [0.07, 0.081],
        [0.121, 0.16],
        [0.133, 0.174],
        [0.061, 0.117],
        [0.123, 0.173],
        [0.073, 0.1],
        [0.012, -0.041],
        [0.022],
      ],
      EagleMantle: [
        [0],
        [0],
        [0, 0.21, 0.165],
        [0, 0.25, 0.2],
        [0, 0.238, 0.196],
        [0, 0.19, 0.144],
        [0, 0.212, 0.17],
        [0, 0.235, 0.197],
        [0, 0.17, 0.13],
        [0],
        [0],
      ],
      EagleArm: [0, 0.08, 0.38, 0.44, 0.34, 0.273, 0.37, 0.421, 0.299, 0.028, 0],
      EagleTip: [0, 0.163, 1.24, 1.35, 1.16, 1.067, 1.21, 1.29, 1.07, 0.12, 0],
      EagleHand: [0, -0.095, -0.055, 0],
      EagleCape: breeze,
      blink: [
        [0, 1],
        [0.52, 1],
        [0.59, 0.1],
        [0.7, 1],
        [3.83, 1],
        [3.93, 0.1],
        [4.04, 1],
        [5.4, 1],
      ],
    }),
    clip("eagle-thinking", 5.6, {
      Chest: [[0.014], [-0.016], [0.014]],
      EagleHead: [
        [0.112, -0.05, 0.035],
        [0.07, -0.116, 0.092],
        [0.013, -0.123, 0.093],
        [-0.06, -0.096, 0.106],
        [0.025, 0.067, 0.014],
        [0.112, -0.05, 0.035],
      ],
      EagleMantle: [
        [-0.11, 0.51, 0.45],
        [-0.125, 0.52, 0.48],
        [-0.11, 0.51, 0.45],
      ],
      EagleArm: [
        [-1.51, 0, 0],
        [-1.56, 0, 0],
        [-1.51, 0, 0],
      ],
      EagleTip: [
        [-0.57, -0.25, -0.354],
        [-0.63, -0.28, -0.4],
        [-0.57, -0.25, -0.354],
      ],
      EagleCape: breeze,
      blink: [
        [0, 1],
        [1.3, 1],
        [1.5, 0.079],
        [2.36, 0.079],
        [2.52, 1],
        [5.6, 1],
      ],
    }),
    clip("eagle-blocked", 3.6, {
      Chest: [[0.046], [0.066], [0.046]],
      EagleHead: [
        [0.13, -0.127, -0.079],
        [0.115, 0.143, -0.044],
        [0.145, -0.117, -0.082],
        [0.15, 0.123, -0.053],
        [0.13, -0.127, -0.079],
      ],
      EagleArm: [-0.052, -0.156, -0.052],
      EagleWing: [-0.055, -0.103, -0.055],
      EagleHand: [0.38, 0.56, 0.38],
      EagleCape: breeze,
      blink: [
        [0, 1],
        [1.28, 1],
        [1.37, 0.1],
        [1.61, 1],
        [3.6, 1],
      ],
    }),
    clip("eagle-completed", 3.4, {
      Chest: [[0], [-0.054], [-0.026], [0]],
      EagleHead: [[0], [-0.086, -0.083], [0.154, -0.111], [-0.092, -0.11], [0.037, -0.083], [-0.057], [0]],
      EagleMantle: [[0], [0, 0.21, 0.193], [0, 0.33, 0.291], [0, 0.3, 0.279], [0, 0.33, 0.289], [0, 0.11, 0.09], [0]],
      EagleArm: [0, 0.58, 0.76, 0.66, 0.742, 0.294, 0],
      EagleTip: [0, 1.31, 1.56, 1.433, 1.403, 0.48, 0],
      EagleCape: breeze,
      blink: [
        [0, 1],
        [0.73, 1],
        [0.82, 0.08],
        [1.23, 0.08],
        [1.37, 1],
        [3.4, 1],
      ],
    }),
    clip("eagle-tired", 7.6, {
      Chest: [[0.063], [0.103], [0.138], [0.044], [0.086], [0.134], [0.063]],
      EagleHead: [[0.12], [0.21], [0.257], [-0.027], [0.037], [0.206], [0.12]],
      EagleWing: [-0.101, -0.147, -0.101],
      EagleHand: [-0.34, -0.416, -0.34],
      EagleTip: [0.203, 0.391, 0.203],
      EagleCape: breeze,
      blink: [
        [0, 0.93],
        [1.95, 0.1],
        [2.59, 0.1],
        [2.96, 1],
        [4.8, 0.74],
        [6.16, 0.086],
        [6.6, 0.086],
        [7.6, 0.93],
      ],
    }),
    clip("eagle-sleeping", 4.6, {
      Chest: [[0.143], [0.121], [0.143]],
      EagleHead: [
        [0.296, -0.091, 0.128],
        [0.319, -0.083, 0.126],
        [0.296, -0.091, 0.128],
      ],
      EagleWing: [-0.132, -0.144, -0.132],
      EagleHand: [-0.48, -0.5, -0.48],
      EagleArm: [-0.22, -0.194, -0.22],
      EagleTip: [0.813, 0.826, 0.813],
      EagleCape: breeze,
      blink: [
        [0, 0.08],
        [4.6, 0.08],
      ],
    }),
  ];
}
