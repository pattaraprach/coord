import sunrise from "./sunrise.webp";
import twilight from "./twilight.webp";
import sleeper from "./sleeper.webp";
import cloud from "./cloud.webp";
import swallow from "./swallow.glb?inline";
import model from "./guild.glb?inline";
import type { Motion, Pose } from "./state";

export const skies = {
  sunrise: { image: sunrise, sun: "#ffe2b7", fill: "#fff5eb", ground: "#e3cedf", intensity: 2.28 },
  twilight: { image: twilight, sun: "#ffb070", fill: "#939cf4", ground: "#a97391", intensity: 1.65 },
};

function foreground(points: [number, number][]) {
  const outline = points.map(([x, y]) => (x / 1671) * 100 + "% " + (y / 941) * 100 + "%");
  return "polygon(" + outline.join(",") + ")";
}

const crateLamp = ["91.55%", "66.8%"];

export const guild = {
  model,
  swallow,
  cloud,
  sleeper,
  skies,
  // Windows into both 1671 × 941 paintings, in source pixels.
  skyDetails: [
    { name: "airship", x: 125, y: 57, width: 182, height: 104 },
    { name: "vine", x: 86, y: 49, width: 61, height: 63 },
    { name: "sprig", x: 119, y: 22, width: 63, height: 54 },
    { name: "ivy", x: 206, y: 31, width: 42, height: 35 },
    { name: "bough", x: 272, y: 46, width: 53, height: 52 },
    { name: "shoot", x: 72, y: 178, width: 54, height: 64 },
  ],
  lanterns: [
    ["33.5%", "35.35%"],
    ["48.55%", "39.65%"],
    ["63.04%", "40.62%"],
    ["62.64%", "49.9%"],
    crateLamp,
  ],
  crateLamp,
  stars: [
    ["9.28%", "16.13%"],
    ["19.63%", "13.72%"],
    ["35.67%", "12.09%"],
    ["45.43%", "11.36%"],
    ["64.84%", "7.69%"],
    ["72.02%", "4.61%"],
  ],
  // Foreground silhouettes shared by the 1671 × 941 day and night paintings.
  bookCrate: foreground([
    [1408.5, 609],
    [1422.5, 605],
    [1422.5, 596],
    [1420, 593],
    [1420, 590.5],
    [1429, 590],
    [1429, 574.5],
    [1463, 567],
    [1510, 574.5],
    [1510, 590],
    [1506, 592],
    [1522, 594],
    [1528, 578],
    [1571, 578],
    [1571, 671],
    [1440, 671],
    [1440, 670],
    [1413.5, 667],
    [1414.5, 622.5],
    [1408.5, 621.5],
  ]),
  quill: foreground([
    [1185, 665],
    [1194, 644],
    [1196, 637],
    [1197, 628],
    [1200, 619],
    [1209, 603],
    [1216, 594],
    [1221, 589],
    [1228, 584],
    [1235, 580],
    [1242, 577],
    [1247, 576],
    [1242, 589],
    [1240, 592],
    [1239, 595],
    [1230, 611],
    [1222, 623],
    [1216, 631],
    [1210, 636],
    [1202, 639],
    [1198, 646],
    [1189, 666],
  ]),
  birds: ["Jay", "Owl", "Eagle"],
  stations: [
    { x: 0.228, y: 0.799, scale: 0.115, turn: -1.032 },
    { x: 0.471, y: 0.846, scale: 0.132, turn: 0.58 },
    { x: 0.796, y: 0.661, scale: 0.116, turn: 0.74 },
  ],
};

export type Seat = {
  id: string;
  bird: string;
  pose: Pose;
  motion: Motion;
  started?: number;
  x: number;
  y: number;
  turn: number;
  scale: number;
};

export function station(index: number, count: number, narrow: boolean, portrait: boolean) {
  const original = guild.stations[index];
  if (portrait)
    return {
      ...original,
      x: count === 1 ? 0.5 : [0.295, 0.54, 0.786][index],
      y: [0.65, 0.8, 0.642][index],
      scale: index === 0 ? 0.057 : 0.063,
    };
  if (narrow) return { ...original, x: count === 1 ? 0.5 : [0.19, 0.5, 0.81][index], scale: 0.097 };
  return original;
}
