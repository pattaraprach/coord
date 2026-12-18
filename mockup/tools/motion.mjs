// Bake evenly spaced cyclic poses into GLB keys. Limiting tangents keeps
// feather and tool tips inside the range set by neighbouring poses.
export function smoothLoop(poses, subdivisions = 6) {
  if (poses.length <= 2) return poses;
  const count = poses.length - 1;
  const scalar = typeof poses[0] === "number";
  const components = scalar ? 1 : 3;
  const value = (i, axis) => (scalar ? poses[i] : (poses[i][axis] ?? 0));
  function tangent(i, axis) {
    const before = value(i, axis) - value(i === 0 ? count - 1 : i - 1, axis);
    const after = value(i === count ? 1 : i + 1, axis) - value(i, axis);
    return before * after > 0 ? (2 * before * after) / (before + after) : 0;
  }
  const samples = [];
  for (let i = 0; i < count; i++) {
    for (let j = 0; j < subdivisions; j++) {
      const t = j / subdivisions;
      const mix = t * t * (3 - 2 * t);
      const sample = Array.from(
        { length: components },
        (_, axis) =>
          value(i, axis) * (1 - mix) +
          value(i + 1, axis) * mix +
          t * (1 - t) * ((1 - t) * tangent(i, axis) - t * tangent(i + 1, axis)),
      );
      samples.push(scalar ? sample[0] : sample);
    }
  }
  samples.push(poses[count]);
  return samples;
}
