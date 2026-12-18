type Gesture = { at: number; kind: "listen" | "call"; duration: number };

export function visits(first: boolean, random = Math.random) {
  const range = (min: number, max: number) => min + random() * (max - min);
  const direction = random() < 0.5 ? -1 : 1;
  const offset = range(-10, 9);
  const start = first ? 0.25 : range(3, 15);
  const quiet = !first && random() < 0.3;
  const duration = first ? 13 : random() < 0.55 ? range(5, 12) : range(28, 72);
  const approach = range(2.4, 3.05);
  let landing = start + approach;
  const birds = [0, 1, 2].map((i) => {
    if (i) landing += range(0.51, 0.77);
    const departure = landing + duration + i * 0.38 + range(0, 0.25);
    const still = quiet || (!first && i === 2 && random() < 0.38);
    const hop = first ? start + 8.65 + 1.14 * i : landing + range(1.6, duration - 1.3);
    return {
      approach: approach + i * 0.12,
      landing,
      departure,
      away: range(1.92, 3.1),
      entry: i === 1 ? direction : i - 1,
      exit: i === 1 ? -direction : i - 1,
      arc: i === 1 ? range(61, 78) : range(20, 54),
      perch: 769 + offset + i * 60,
      face: i === 0 ? 1 : i === 2 ? -1 : -direction,
      hop: still ? Infinity : hop,
      gestures: [] as Gesture[],
    };
  });

  const turns: { at: number; face: number }[] = [];
  let side = birds[1].face;
  for (let at = landing + 0.48; !quiet && at < birds[1].departure - 1.8; at += range(6, 11)) {
    for (let exchange = 0; exchange < 2; exchange++) {
      const cue = at + exchange * 1.55;
      const neighbour = birds[1 + side];
      const centre = birds[1];
      const pair = [neighbour, centre];
      if (
        pair.every(
          (b) => Number.isFinite(b.hop) && cue + 2.1 < b.departure && (b.hop < cue - 0.85 || b.hop > cue + 1.7),
        )
      ) {
        turns.push({ at: cue - 0.34, face: side });
        const [caller, listener] = exchange ? [centre, neighbour] : pair;
        caller.gestures.push({ at: cue, kind: "call", duration: range(0.49, 0.62) });
        listener.gestures.push({ at: cue + 0.09, kind: "listen", duration: 0.54 });
        listener.gestures.push({ at: cue + 0.72, kind: "call", duration: range(0.48, 0.65) });
        caller.gestures.push({ at: cue + 0.81, kind: "listen", duration: 0.46 });
      }
      side *= -1;
    }
  }
  return { birds, turns, end: Math.max(...birds.map((b) => b.departure + b.away)) };
}

// Upper edge of the blue tiles in the two 1671 × 941 backgrounds.
export function roofY(x: number) {
  return x < 800 ? 207 + (x - 775) * 0.36 : 216 + (x - 800) * 0.244;
}
