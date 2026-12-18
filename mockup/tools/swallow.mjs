import { smoothLoop } from "./motion.mjs";
import * as T from "three";
import { meshTools } from "./mesh.mjs";

export function swallow() {
  const scene = new T.Scene(),
    bones = [];
  function joint(parent, name, x, y, z) {
    const b = new T.Bone();
    b.name = name;
    b.position.set(x, y, z);
    bones.push(b);
    parent.add(b);
    return b;
  }
  const body = joint(scene, "Body", 0, 0.42, 0);
  const head = joint(body, "Crown", 0, 0.19, 0.14);
  const bill = joint(head, "Bill", 0, 0.094, 0.247);
  const tail = joint(body, "Fan", 0, -0.066, -0.223);
  const feet = joint(body, "Feet", 0, -0.19, 0.015);
  const pos = [],
    colors = [],
    idx = [],
    joints = [],
    weights = [];
  const { loft, face, loop, rod } = meshTools((bone, color, point) => {
    pos.push(...point);
    colors.push(...new T.Color(color).toArray());
    const wrist = bone.children[0];
    const bend = wrist?.name.endsWith("Tip") ? T.MathUtils.smoothstep(-point[2], 0.16, 0.5) : 0;
    joints.push(bend === 1 ? 0 : bones.indexOf(bone), bend ? bones.indexOf(wrist) : 0, 0, 0);
    weights.push(1 - bend, bend, 0, 0);
    return pos.length / 3 - 1;
  }, idx);
  const navy = 0x142649,
    blue = 0x24569a,
    sky = 0x3983cb,
    white = 0xffedd3,
    gold = 0xffa13b;
  const oval = (y, z, w, d) => loop(8, (a, b) => [a * w, y, z + b * d]);
  loft(
    body,
    [navy, blue, blue, navy],
    [
      oval(0.153, -0.052, 0.117, 0.169),
      oval(0.234, -0.027, 0.225, 0.292),
      oval(0.44, -0.044, 0.291, 0.368),
      oval(0.62, 0.022, 0.224, 0.265),
      oval(0.726, 0.046, 0.151, 0.155),
    ],
  );
  const bib = [
    [0, 0.191, 0.178],
    [0.173, 0.295, 0.221],
    [0.217, 0.454, 0.231],
    [0.147, 0.61, 0.247],
    [0, 0.612, 0.3],
  ];
  for (const side of [-1, 1]) {
    const p = (x, y, z) => [x * side, y, z];
    const edge = bib.map((a) => p(...a));
    for (let i = 1; i < edge.length; i++) face(body, white, edge[i - 1], edge[i], [0, 0.44, 0.354]);
    const wing = joint(body, side < 0 ? "Left" : "Right", side * 0.232, 0.083, 0.094);
    joint(wing, wing.name + "Tip", side * 0.048, -0.08, -0.31);
    const fold = (z, h, w, y) => loop(6, (a, b) => p(0.266 + w * a, y + h * b, z));
    loft(
      wing,
      [sky, blue, navy],
      [
        fold(0.145, 0.068, 0.05, 0.47),
        fold(-0.035, 0.166, 0.081, 0.44),
        fold(-0.344, 0.102, 0.05, 0.377),
        fold(-0.592, 0.009, 0.009, 0.305),
      ],
    );
    for (let i = 0; i < 3; i++) {
      const a = p(0.348, 0.548 - i * 0.068, -0.085),
        b = p(0.269, 0.362 - i * 0.047, -0.662 + i * 0.082);
      face(wing, navy, a, p(0.346, 0.422 - i * 0.061, -0.158), b, p(0.315, 0.43 - i * 0.057, -0.327));
      face(wing, i === 0 ? white : blue, a, b, p(0.356, 0.478 - i * 0.06, -0.19));
    }
    face(
      wing,
      white,
      p(0.354, 0.467, -0.124),
      p(0.343, 0.363, -0.143),
      p(0.324, 0.32, -0.274),
      p(0.348, 0.397, -0.211),
    );
    face(tail, navy, p(0.163, 0.358, -0.211), p(0.188, 0.453, -0.91), p(0.011, 0.319, -0.468), [0, 0.28, -0.213]);
    face(tail, blue, p(0.163, 0.358, -0.211), p(0.188, 0.453, -0.91), p(0.057, 0.395, -0.533));
    rod(feet, 0x854024, p(0.09, 0.223, 0.018), p(0.088, 0.026, -0.013), 0.031, 0.023, 5);
    rod(feet, 0xb55b21, p(0.088, 0.026, -0.048), p(0.128, 0.02, 0.145), 0.034, 0.015, 5);
  }
  loft(
    head,
    [navy, blue, sky],
    [
      oval(0.531, 0.133, 0.148, 0.164),
      oval(0.674, 0.167, 0.257, 0.25),
      oval(0.87, 0.146, 0.24, 0.227),
      oval(0.973, 0.131, 0.126, 0.131),
    ],
  );
  for (const side of [-1, 1]) {
    const p = (x, y, z) => [side * x, y, z];
    face(head, white, p(0.251, 0.65, 0.072), p(0.274, 0.748, 0.129), p(0.196, 0.713, 0.375), p(0.143, 0.532, 0.307));
    face(head, 0xe2702a, p(0.171, 0.726, 0.362), [0, 0.77, 0.44], [0, 0.502, 0.351], p(0.148, 0.552, 0.306));
    face(head, navy, p(0.253, 0.754, 0.09), p(0.186, 0.849, 0.344), p(0.107, 0.743, 0.427), p(0.239, 0.706, 0.273));
    const iris = (r, d) => loop(9, (a, b) => p(0.197 + a * r * 0.72 + d, 0.781 + b * r, 0.338 - a * r * 0.69 + d));
    face(head, 0x0b1121, ...iris(0.069, 0.006));
    face(head, 0xffffff, ...iris(0.022, 0.012).map(([x, y, z]) => [x, y + 0.019, z]));
    face(head, navy, p(0.021, 0.946, 0.254), p(0.14, 0.903, 0.052), [0, 1.042, -0.112]);
    face(head, blue, p(0.14, 0.903, 0.052), [0, 0.934, -0.03], [0, 1.042, -0.112]);
    face(head, gold, p(0.113, 0.726, 0.379), [0, 0.806, 0.401], [0, 0.701, 0.597]);
    face(bill, 0xd67812, p(0.104, 0.721, 0.382), [0, 0.702, 0.579], [0, 0.625, 0.403]);
  }
  const geometry = new T.BufferGeometry();
  geometry.setIndex(idx);
  for (const [name, array, stride] of [
    ["position", pos, 3],
    ["color", colors, 3],
    ["skinWeight", weights, 4],
  ])
    geometry.setAttribute(name, new T.Float32BufferAttribute(array, stride));
  geometry.setAttribute("skinIndex", new T.Uint16BufferAttribute(joints, 4));
  const mesh = new T.SkinnedMesh(
    geometry,
    new T.MeshStandardMaterial({ vertexColors: true, flatShading: true, side: T.DoubleSide }),
  );
  mesh.name = "Swallow";
  scene.updateMatrixWorld(true);
  mesh.bind(new T.Skeleton(bones));
  scene.add(mesh);
  function clip(name, duration, poses) {
    return new T.AnimationClip(
      name,
      duration,
      Object.entries(poses).map(
        ([bone, angles]) =>
          new T.QuaternionKeyframeTrack(
            bone + ".quaternion",
            angles.map((_, i) => (duration * i) / (angles.length - 1)),
            angles.flatMap(([x = 0, y = 0, z = 0]) =>
              new T.Quaternion().setFromEuler(new T.Euler(x, y, z, "ZYX")).toArray(),
            ),
          ),
      ),
    );
  }
  const beat = (side) => smoothLoop(
    [1.04, 0.63, -0.28, -0.72, -0.58, -0.19, 0.32, 0.81, 1.04].map((angle, i) =>
      [0, -side * (1.32 + 0.19 * Math.sin(i * Math.PI / 4)), side * angle]
    ), 2,
  );
  const tips = smoothLoop([[0.12], [0.52], [0.28], [-0.17], [-0.51], [-0.34], [0.12]], 3);
  const animations = [
    clip("Flight", 0.243, {
      Left: beat(-1),
      Right: beat(1),
      LeftTip: tips,
      RightTip: tips,
      Body: smoothLoop([[0.46], [0.37], [0.46]]),
      Crown: smoothLoop([[-0.38], [-0.3], [-0.38]]),
      Feet: [[1.15], [1.15]],
      Fan: smoothLoop([[0.06], [-0.19], [0.06]]),
    }),
    clip("Glide", 1, {
      Left: [[0, 1.49, -0.38], [0, 1.49, -0.38]],
      Right: [[0, -1.49, 0.38], [0, -1.49, 0.38]],
      Body: [[0.48], [0.48]],
      Crown: [[-0.39], [-0.39]],
      Feet: [[1.15], [1.15]],
    }),
    clip("Flare", 1, {
      Left: [[0, 1.16, -1.23], [0, 1.16, -1.23]],
      Right: [[0, -1.16, 1.23], [0, -1.16, 1.23]],
      LeftTip: [[0.32], [0.32]],
      RightTip: [[0.32], [0.32]],
      Fan: [[-0.31], [-0.31]],
      Feet: [[-0.39], [-0.39]],
      Crown: [[0.17], [0.17]],
    }),
    clip("Listen", 0.54, {
      Crown: smoothLoop([[0], [0.1, 0.12, 0.41], [0.21, 0.17, 0.45], [0.15, 0.11, 0.4], [0]]),
      Fan: smoothLoop([[0], [0.04], [0.22], [0.06], [0]]),
    }),
    clip("Hop", 0.58, {
      Left: smoothLoop([[0], [0, 0.23, -0.23], [0, 0.73, -0.62], [0, 0.35, -0.28], [0, 0.18, -0.28], [0]]),
      Right: smoothLoop([[0], [0, -0.23, 0.23], [0, -0.73, 0.62], [0, -0.35, 0.28], [0, -0.18, 0.28], [0]]),
      Fan: smoothLoop([[0], [0.29], [-0.14], [-0.23], [0.35], [0]]),
      Feet: smoothLoop([[0], [0], [0.65], [0.24], [-0.14], [0]]),
      Crown: smoothLoop([[0], [-0.13], [-0.03], [0.27], [0.14], [0]]),
    }),
    clip("Chirp", 0.32, {
      Bill: smoothLoop([[0], [0.61], [0.08], [0]]),
      Crown: smoothLoop([[0], [-0.42, 0.13, 0.08], [0.095], [0]]),
      Fan: smoothLoop([[0], [0.35], [0]]),
    }),
  ];
  return { scene, animations };
}
