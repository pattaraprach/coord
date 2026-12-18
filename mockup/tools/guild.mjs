import { owlWork } from "./owl-work.mjs";
import { jayWork } from "./jay-work.mjs";
import { skeletalClip } from "../src/world/skeletal-clip.ts";
import { smoothLoop } from "./motion.mjs";
import { swallow } from "./swallow.mjs";
import { makeEagle, eagleClips } from "./eagle.mjs";
import { makeOwl, makeDesk } from "./owl.mjs";
import { makeJay, makeBench } from "./jay.mjs";
// Run with node tools/guild.mjs from mockup to rebuild the shared Sky Guild asset.
import * as T from "three";
import { GLTFExporter } from "three/addons/exporters/GLTFExporter.js";
import { readFile, writeFile } from "node:fs/promises";

globalThis.FileReader = class {
  async readAsArrayBuffer(blob) {
    this.result = await blob.arrayBuffer();
    this.onloadend();
  }
};
const scene = new T.Scene();
const bones = [];
function joint(name, parent, ...position) {
  const bone = new T.Bone();
  bone.name = name;
  bone.position.set(...position);
  parent.add(bone);
  bones.push(bone);
  return bone;
}
const root = joint("Root", scene, 0, 0, 0);
const chest = joint("Chest", root, 0, 0.45, 0);
joint("Head", chest, 0, 0.71, 0.04);
const wings = [-1, 1].map((s, i) => joint(["Port", "Starboard"][i], chest, s * 0.37, 0.58, 0));
joint("Plans", chest, 0, 0.63, 0);
scene.updateMatrixWorld(true);

const paint = new T.MeshStandardMaterial({ vertexColors: true, roughness: 0.84, flatShading: true, side: T.DoubleSide });
let positions = [],
  colors = [],
  indices = [],
  joints = [],
  weights = [],
  uv = [];
function part(bone, color, shape, [x, y, z], [rx = 0, ry = 0, rz = 0] = []) {
  const offset = positions.length / 3;
  shape.applyMatrix4(new T.Matrix4().makeRotationFromEuler(new T.Euler(rx, ry, rz))).translate(x, y, z);
  const c = new T.Color(color);
  const vertices = shape.attributes.position;
  shape.computeBoundingBox();
  const { min, max } = shape.boundingBox;
  const span = max.y - min.y;
  for (let i = 0; i < vertices.count; i++) {
    positions.push(vertices.getX(i), vertices.getY(i), vertices.getZ(i));
    const height = vertices.getY(i);
    const t = (height - min.y) / Math.max(0.15, span);
    const shade = (1 - t) * Math.min(0.42, span * 1.1);
    const occlusion = bone === chest ? 0.22 * Math.exp(-(((height - 1.29) / 0.142) ** 2)) : 0;
    const lit = 1.09 - shade - occlusion;
    const bounce = shade * 0.035;
    const rgb = [c.r * lit + bounce, c.g * (lit + 0.18 * shade) + bounce, c.b * (lit + 0.67 * shade) + bounce * 1.5];
    colors.push(...rgb.map((v) => Math.min(255, Math.round(v * 255))));
    uv.push(vertices.getX(i) * 0.7, (vertices.getZ(i) + vertices.getY(i)) * 1.6);
    joints.push(bones.indexOf(bone), 0, 0, 0);
    weights.push(1, 0, 0, 0);
  }
  if (shape.index) for (const i of shape.index.array) indices.push(i + offset);
  else for (let i = 0; i < vertices.count; i++) indices.push(i + offset);
}
function finish(name, skinned = true, rig) {
  if (!positions.every(Number.isFinite)) throw Error("Invalid vertices in " + name);
  const g = new T.BufferGeometry();
  g.setIndex(indices);
  g.setAttribute("position", new T.Float32BufferAttribute(positions, 3));
  g.setAttribute("color", new T.Uint8BufferAttribute(colors, 3, true));
  if (skinned) {
    if (uv.length) g.setAttribute("uv", new T.Float32BufferAttribute(uv, 2));
    g.setAttribute("skinIndex", new T.Uint16BufferAttribute(joints, 4));
    g.setAttribute("skinWeight", new T.Float32BufferAttribute(weights, 4));
  } else g.setAttribute("uv", new T.Float32BufferAttribute(uv, 2));
  const mesh = skinned ? new T.SkinnedMesh(g, paint) : new T.Mesh(g, paint.clone());
  if (skinned) mesh.bind(rig);
  mesh.name = name;
  scene.add(mesh);
  console.log(name, indices.length / 3);
  positions = [];
  colors = [];
  indices = [];
  joints = [];
  weights = [];
  uv = [];
  return mesh;
}
function box(b, c, p, size, r) {
  part(b, c, new T.BoxGeometry(...size), p, r);
}
function taper(b, c, from, to, a, z, n = 7) {
  const dir = new T.Vector3(...to).sub(new T.Vector3(...from));
  const mid = new T.Vector3(...from).addScaledVector(dir, 0.5);
  const q = new T.Quaternion().setFromUnitVectors(new T.Vector3(0, 1, 0), dir.clone().normalize());
  part(b, c, new T.CylinderGeometry(z, a, dir.length(), n).applyQuaternion(q), mid.toArray());
}
const jayHead = joint("JayHead", chest, 0, 0.93, 0.615);
const eyes = joint("JayEyes", jayHead, 0, 0.575, 0.36);
const wrist = joint("Mallet", wings[0], -0.035, 0.134, 1.16);
scene.updateMatrixWorld(true);
makeJay({ root, chest, head: jayHead, eyes, wings, wrist, bones, positions, indices, colors, joints, weights, uv });
finish("Jay", true, new T.Skeleton(bones));
makeOwl({ root, chest, joint, bones, positions, indices, colors, joints, weights, uv });
scene.updateMatrixWorld(true);
finish("Owl", true, new T.Skeleton(bones));
makeEagle({ root, chest, joint, bones, positions, indices, colors, joints, weights, uv });
scene.updateMatrixWorld(true);
const eagle = finish("Eagle", true, new T.Skeleton(bones));
const crest = await readFile(new URL("../../assets/staff/img/guild-crest.webp", import.meta.url));
eagle.userData.cloakPrint = "data:image/webp;base64," + crest.toString("base64");
makeDesk({ root, box, taper, part, finish });
const nail = makeBench({ box, taper, root });
const bench = finish("Bench", false);
bench.position.set(-0.13, 0, 1.425);
bench.rotation.y = 0.59;
bench.userData.nail = bench.localToWorld(new T.Vector3(...nail)).toArray();
function clip(name, duration, keys) {
  const tracks = Object.entries(keys).map(([key, poses]) => [
    key, key === "blink" || name === "eagle-patrol" ? poses : smoothLoop(poses)
  ]);
  return skeletalClip(name, duration, Object.fromEntries(tracks));
}
function spin(name, turns) {
  const times = Array.from({ length: 9 }, (_, i) => i * 14 / 8);
  return new T.QuaternionKeyframeTrack(
    name + ".quaternion",
    times,
    times.flatMap(t => new T.Quaternion().setFromEuler(new T.Euler(0, turns * 2 * Math.PI * t / 14, 0)).toArray()),
  );
}
const animations = [
  new T.AnimationClip("armillary", 14, [spin("Meridians", 1), spin("InnerRing", -2)]),
  owlWork(scene),
  clip("owl-idle", 7.2, {
    Chest: [[-0.026], [-0.056], [-0.026]],
    OwlHead: [[-0.064], [-0.175, -0.176, -0.07], [-0.165, -0.164, -0.02], [-0.115, 0.165, 0.036], [-0.125, 0.163, 0.058], [-0.064]],
    Folio: [[0.194], [0.258, 0.028, 0.036], [0.199, 0.019], [0.194]],
    blink: [
      [0, 1],
      [1.03, 1],
      [1.14, 0.079],
      [1.28, 1],
      [4.4, 1],
      [4.49, 0.07],
      [4.62, 1],
      [7.2, 1],
    ],
  }),
  clip("owl-thinking", 5.2, {
    Chest: [[-0.033], [-0.065], [-0.033]],
    OwlHead: [
      [-0.12, -0.14, 0.115],
      [-0.23, -0.18, 0.205],
      [-0.24, -0.1, 0.154],
      [-0.182, 0.036, 0.118],
      [-0.12, -0.14, 0.115],
    ],
    Folio: [
      [-0.091, 0, 0.072],
      [-0.157, -0.065, 0.119],
      [-0.091, 0, 0.072],
    ],
    blink: [
      [0, 1],
      [1.22, 1],
      [1.45, 0.079],
      [1.89, 0.079],
      [2.04, 1],
      [4.05, 1],
      [4.2, 0.28],
      [4.45, 1],
      [5.2, 1],
    ],
  }),
  clip("owl-blocked", 3.8, {
    Chest: [[0.024], [0.054], [0.024]],
    OwlHead: [
      [0.02, -0.092, -0.156],
      [0.073, 0.102, -0.19],
      [0.045, -0.117, -0.167],
      [0.06, 0.105, -0.182],
      [0.02, -0.092, -0.156],
    ],
    Folio: [
      [-0.105, 0.117, -0.114],
      [-0.022, -0.097, 0.076],
      [-0.118, 0.106, -0.145],
      [-0.105, 0.117, -0.114],
    ],
    blink: [
      [0, 1],
      [1.22, 1],
      [1.31, 0.07],
      [1.43, 1],
      [1.6, 1],
      [1.69, 0.07],
      [1.8, 1],
      [3.8, 1],
    ],
  }),
  clip("owl-completed", 3.6, {
    Chest: [[0], [-0.092], [-0.05], [0]],
    OwlHead: [[0], [-0.211, -0.049], [0.06, -0.062], [-0.173, -0.048], [0.046], [-0.136], [0]],
    Folio: [[0], [-0.14, 0.032, 0.164], [-0.09, 0.01, 0.084], [-0.14, 0.032, 0.145], [0]],
    "Folio.position": [
      [0, 0.615, 0.91],
      [0.038, 0.754, 0.97],
      [0.012, 0.704, 0.945],
      [0, 0.615, 0.91],
    ],
    blink: [
      [0, 1],
      [0.4, 1],
      [0.52, 0.09],
      [1.12, 0.09],
      [1.3, 1],
      [2.39, 1],
      [2.49, 0.09],
      [2.7, 1],
      [3.6, 1],
    ],
  }),
  clip("owl-tired", 8.2, {
    Chest: [[0.058], [0.122], [0.164], [0.052], [0.088], [0.125], [0.19], [0.058]],
    OwlHead: [[0.08], [0.127], [0.207], [-0.064], [0.04], [0.17], [0.213], [0.08]],
    Folio: [[0.144], [0.27], [0.336], [0.1], [0.177], [0.278], [0.392], [0.144]],
    blink: [
      [0, 0.87],
      [1.16, 0.54],
      [2, 0.085],
      [2.81, 0.085],
      [3.1, 1],
      [5.21, 0.72],
      [6.1, 0.085],
      [7.24, 0.085],
      [8.2, 0.87],
    ],
  }),
  clip("owl-sleeping", 4.8, {
    Chest: [[0.31], [0.295], [0.31]],
    OwlHead: [
      [0.139, -0.054, 0.165],
      [0.156, -0.054, 0.165],
      [0.139, -0.054, 0.165],
    ],
    Folio: [[0.21], [0.228], [0.21]],
    "Folio.position": [
      [0, 0.774, 0.765],
      [0, 0.761, 0.775],
      [0, 0.774, 0.765],
    ],
    blink: [
      [0, 0.119],
      [4.8, 0.119],
    ],
  }),
  clip("jay-idle", 7.6, {
    Chest: [[0.014], [-0.02], [0.008], [-0.015], [0.014]],
    JayHead: [
      [0.04],
      [-0.07, 0.005, -0.06],
      [-0.11, 0.01, -0.08],
      [-0.09, 0.01, -0.03],
      [-0.02, 0.04],
      [0.05, -0.23, 0.06],
      [0.02, -0.19],
      [0.08, -0.05],
      [0.04],
    ],
    Port: [[0.022], [0.04], [0.027], [0.04], [0.022]],
    Mallet: [[0.034], [0.045], [0.034]],
    Starboard: [[0.078], [0.112], [0.084], [0.107], [0.078]],
    blink: [
      [0, 1],
      [1.26, 1],
      [1.34, 0.09],
      [1.46, 1],
      [5.1, 1],
      [5.18, 0.09],
      [5.29, 1],
      [7.6, 1],
    ],
  }),
  clip("jay-thinking", 5.8, {
    Chest: [[-0.02], [-0.065], [-0.02]],
    JayHead: [
      [-0.09, 0.08, -0.11],
      [-0.21, -0.055, -0.19],
      [-0.24, -0.08, -0.17],
      [-0.18, -0.02, -0.08],
      [-0.02, -0.08, 0.05],
      [-0.09, 0.08, -0.11],
    ],
    Port: [[0.068], [0.11], [0.068]],
    Mallet: [[0.025], [0.012], [0.025]],
    Starboard: [
      [-0.51, -0.22],
      [-0.6, -0.17],
      [-0.54, -0.16],
      [-0.595, -0.2],
      [-0.51, -0.22],
    ],
    blink: [
      [0, 1],
      [2.96, 1],
      [3.07, 0.09],
      [3.26, 1],
      [5.8, 1],
    ],
  }),
  clip("jay-tired", 8, {
    Chest: [[0.09], [0.13], [0.2], [0.26], [0.086], [0.11], [0.19], [0.21], [0.09]],
    JayHead: [[0.04], [0.11], [0.18], [0.29], [-0.045], [0.015], [0.15], [0.16], [0.04]],
    Port: [[-0.055], [-0.1], [-0.18], [-0.25], [-0.06], [-0.09], [-0.17], [-0.195], [-0.055]],
    Mallet: [[-0.084], [-0.105], [-0.084]],
    Starboard: [[0], [-0.04], [-0.125], [-0.194], [0.009], [-0.025], [-0.115], [-0.13], [0]],
    blink: [
      [0, 1],
      [0.9, 0.68],
      [1.9, 0.145],
      [3.06, 0.145],
      [3.42, 1],
      [5.1, 0.79],
      [6.2, 0.14],
      [7, 0.14],
      [8, 1],
    ],
  }),
  clip("jay-sleeping", 4.4, {
    Chest: [[0.382], [0.366], [0.364], [0.377], [0.382]],
    JayHead: [
      [-0.016, 0.025, -0.23],
      [0, 0.025, -0.23],
      [-0.016, 0.025, -0.23],
    ],
    Port: [
      [-0.375, -0.075],
      [-0.349, -0.075],
      [-0.375, -0.075],
    ],
    Mallet: [
      [0.522, 0, 1.57, "ZXY"],
      [0.522, 0, 1.57, "ZXY"],
    ],
    Starboard: [
      [-0.349, -0.167],
      [-0.327, -0.167],
      [-0.349, -0.167],
    ],
    blink: [
      [0, 0.148],
      [4.4, 0.148],
    ],
  }),
  clip("jay-completed", 3.2, {
    Chest: [[0], [-0.11], [0.008], [0]],
    JayHead: [[0], [-0.16, 0.04, -0.12], [-0.08, 0.08, 0.09], [0]],
    Port: [[-0.05], [-0.48], [-0.32], [-0.39], [-0.05]],
    Starboard: [[0.07], [-0.93, 0.34], [-0.81, 0.49], [-1.04, 0.28], [0.07]],
    blink: [
      [0, 1],
      [0.58, 1],
      [0.68, 0.09],
      [1.06, 0.09],
      [1.2, 1],
      [3.2, 1],
    ],
  }),
  jayWork(bench),
  clip("jay-blocked", 3.4, {
    blink: [[0, 1], [1.32, 1], [1.41, 0.08], [1.5, 0.08], [1.63, 1], [3.4, 1]],
    Chest: [[0.11], [0.122], [0.11]],
    JayHead: [
      [0.125, -0.18, 0.16],
      [0.17, 0.11, 0.22],
      [0.168, -0.11, 0.16],
      [0.129, 0.15, 0.21],
      [0.125, -0.18, 0.16],
    ],
    Port: [[-0.1], [-0.13], [-0.1]],
    Starboard: [
      [-0.92, 0, 0.18],
      [-1.08, 0, 0.08],
      [-0.92, 0, 0.18],
    ],
  }),
  ...eagleClips(clip),
];

const glb = await new GLTFExporter().parseAsync(scene, { binary: true, animations });
await writeFile(new URL("../src/world/guild.glb", import.meta.url), new Uint8Array(glb));

const visitor = swallow();
const bird = await new GLTFExporter().parseAsync(visitor.scene, { binary: true, animations: visitor.animations });
await writeFile(new URL("../src/world/swallow.glb", import.meta.url), new Uint8Array(bird));
