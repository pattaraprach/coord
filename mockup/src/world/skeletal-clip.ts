import * as T from "three";

function isVectors(values: number[] | number[][]): values is number[][] {
  return Array.isArray(values[0]);
}

export function skeletalClip(name: string, duration: number, keys: Record<string, number[] | number[][]>) {
  const tracks = Object.entries(keys).flatMap(([key, values]): T.KeyframeTrack | T.KeyframeTrack[] => {
    if (key === "blink" && isVectors(values)) {
      const eyes = name.startsWith("owl-")
        ? ["OwlLeftEye", "OwlRightEye"]
        : name.startsWith("eagle-")
          ? ["EagleLeftEye", "EagleRightEye"]
          : ["JayEyes"];
      return eyes.map(
        (eye) =>
          new T.VectorKeyframeTrack(
            eye + ".scale",
            values.map(([time]) => time),
            values.flatMap(([, open]) => [1, open, 1]),
          ),
      );
    }
    const times = values.length === 1 ? [0] : values.map((_, i) => (i * duration) / (values.length - 1));
    if (!isVectors(values)) {
      const axis = new T.Vector3(-Math.sin(0.74) * Math.cos(0.295), Math.sin(0.295), Math.cos(0.74) * Math.cos(0.295));
      return new T.QuaternionKeyframeTrack(
        key + ".quaternion",
        times,
        values.flatMap((angle) => new T.Quaternion().setFromAxisAngle(axis, angle).toArray()),
      );
    }
    if (key.endsWith(".position")) return new T.VectorKeyframeTrack(key, times, values.flat());
    return new T.QuaternionKeyframeTrack(
      key + ".quaternion",
      times,
      values.flatMap((v) => new T.Quaternion().setFromEuler(new T.Euler(...v)).toArray()),
    );
  });
  return new T.AnimationClip(name, duration, tracks);
}
