const motion = matchMedia("(prefers-reduced-motion: reduce)");
export const roles = ["coordinator", "fixer", "checker", "builder"];
const images = {};
export function loadSprites(sources) {
  return Promise.all(
    [...roles, "plinth", "lantern"].map(async (name) => {
      const image = (images[name] = new Image());
      image.src = sources[name];
      await image.decode();
    }),
  );
}
// Each entry gives the atlas cell, exposure in milliseconds and optional cue.
const clips = {
  Working: [
    [0, 410],
    [1, 245],
    [0, 270],
    [1, 205],
    [2, 280],
    [3, 185, "impact"],
    [1, 265],
    [0, 180],
  ],
  Idling: [
    [4, 1210],
    [5, 115],
    [4, 790],
    [6, 640],
    [4, 510],
    [7, 760],
  ],
  Slacking: [
    [8, 480],
    [9, 650],
    [10, 870],
    [11, 730],
    [10, 780],
    [9, 630],
  ],
  Startled: [
    [12, 185, "pop"],
    [13, 240, "startle"],
    [14, Infinity],
  ],
  Proud: [
    [2, 170],
    [3, 145, "impact"],
    [2, 130],
    [3, 200, "impact"],
    [15, 850, "flourish"],
  ],
  Wave: [[15, 1020, "flourish"]],
};
const reactions = { Working: "Proud", Idling: "Wave", Slacking: "Startled" };
const { PI, sin, cos, exp } = Math;
const palettes = {
  coordinator: ["#ffd253", "#fff2bc", "#47a7ef"],
  fixer: ["#ff6711", "#ffb926", "#fff9b1"],
  checker: ["#b51734", "#8e1731", "#ffde66"],
  builder: ["#23e7fc", "#ffe17a", "#fff4d1"],
};
function star(c, x, y, r) {
  c.beginPath();
  for (let i = 0; i < 8; i++) {
    const a = (i * PI) / 4,
      d = i % 2 ? r * 0.28 : r;
    c.lineTo(x + d * cos(a), y + d * sin(a));
  }
  c.closePath();
  c.fill();
}
function glow(c, x, y, r, color) {
  const g = c.createRadialGradient(x, y, 0, x, y, r);
  g.addColorStop(0, color);
  g.addColorStop(1, "transparent");
  c.fillStyle = g;
  c.fillRect(x - r, y - r, r * 2, r * 2);
}
function particles(c, role, { cue, age, extra }) {
  const t = age / 800,
    impact = cue === "impact",
    pop = cue === "pop",
    lines = cue === "startle";
  const x = impact ? (role === "builder" ? 294 : 339) : 249,
    y = impact ? (role === "builder" ? 217 : 286) : 146;
  const colors = palettes[role];
  c.save();
  if (impact && role === "fixer") {
    c.globalAlpha = exp(-6 * t);
    glow(c, x, y, 155, "#ff9a1c");
  }
  for (let i = 0; i < (extra ? 36 : 21); i++) {
    const a = (2 * PI * i) / 21,
      d = 60 + ((i * 37) % 135);
    let dx = sin(i * 4.37) * d * t,
      dy = -d * 1.65 * t + 197 * t * t;
    if (!impact) {
      dx = cos(a) * (57 + d * t);
      dy = sin(a) * (42 + d * t);
    }
    c.globalAlpha = (1 - t) ** 1.5;
    c.fillStyle = c.strokeStyle =
      pop || lines ? (i % 2 ? "#dbfaff" : "#4ec8ef") : colors[i % 3];
    c.save();
    c.translate(x + dx, y + dy);
    if (lines || (impact && role === "fixer")) {
      c.lineWidth = lines ? 5 : 3;
      c.lineCap = "round";
      c.beginPath();
      c.moveTo(0, 0);
      if (lines) c.lineTo(20 * cos(a), 20 * sin(a));
      else c.lineTo(-sin(i * 4.37) * d * 0.067, (1.65 * d - 394 * t) * 0.067);
      c.stroke();
    } else if (pop) {
      c.beginPath();
      c.arc(0, 0, 2 + (i % 6), 0, PI * 2);
      c.stroke();
    } else if (!impact || i % 3 === (role === "checker" ? 2 : 0)) {
      star(c, 0, 0, 5 + (i % 10));
    } else if (role === "checker" || (role === "coordinator" && i % 3 === 1)) {
      c.globalAlpha *= 0.58;
      c.beginPath();
      c.arc(0, 0, 3 + t * 12, 0, PI * 2);
      c.fill();
    } else {
      c.rotate(a + t * 8);
      if (role === "builder") c.fillRect(-6, -3, 12, 6 * cos(t * 9 + i));
      else {
        c.beginPath();
        c.ellipse(0, 0, 4, 11, 0, 0, PI * 2);
        c.fill();
      }
    }
    c.restore();
  }
  if (role === "checker" && impact) {
    c.fillStyle = "#fffad5";
    star(c, 209, 147, 20 * (1 - t));
  }
  c.restore();
}

export function player(canvas, role, initial, readout) {
  const c = canvas.getContext("2d");
  let state = initial,
    phase = state,
    index = 0,
    elapsed = 0,
    visible = false,
    hover = false,
    focus = false,
    simulation = 0;
  let raf,
    last,
    sample,
    frames = 0,
    fps = 0,
    clock = 0,
    shock = Infinity;
  const effects = [];
  const active = () => hover || focus || simulation > 0;
  function emit(cue, extra = false) {
    if (motion.matches) return;
    if (cue === "impact") shock = 0;
    effects.push({ cue, extra, age: 0 });
  }
  function enter(next, i = 0) {
    phase = next;
    index = i;
    const cue = clips[phase][index][2];
    if (cue) emit(cue, phase === "Proud");
  }
  function reset(next) {
    elapsed = 0;
    enter(next);
  }
  function advance(dt) {
    clock += dt;
    shock += dt;
    for (let i = effects.length - 1; i >= 0; i--) {
      effects[i].age += dt;
      if (effects[i].age >= 800) effects.splice(i, 1);
    }
    if (simulation > 0) {
      simulation = Math.max(0, simulation - dt);
      if (!active() && phase === "Startled") reset(state);
    }
    elapsed += dt;
    while (elapsed >= clips[phase][index][1]) {
      elapsed -= clips[phase][index][1];
      if (index + 1 < clips[phase].length) enter(phase, index + 1);
      else enter(state);
    }
  }
  function draw() {
    const frame = clips[phase][index][0];
    c.clearRect(0, 0, 520, 520);
    const recoil = Number.isFinite(shock)
      ? sin(shock / 36) * exp(-shock / 160)
      : 0;
    const sway = Number.isFinite(shock)
      ? 0.36 * sin(shock / 82) * exp(-shock / 350)
      : 0;
    c.save();
    c.translate(451, 0);
    c.rotate(0.025 * sin(clock / 800) + sway);
    glow(c, 0, 115, 67, "#ffdf77aa");
    c.drawImage(images.lantern, -27, 0, 54, 144);
    c.restore();
    c.drawImage(images.plinth, 64, 356, 392, 231);
    c.fillStyle = "#56301f40";
    c.beginPath();
    c.ellipse(273, 358, 132, 11, 0, 0, 2 * PI);
    c.fill();
    // Cell baseline is y=252. Draw the entire painting in a single pass.
    const shake = role === "fixer" ? Math.round(6 * recoil) : 0;
    c.drawImage(
      images[role],
      (frame % 4) * 256,
      Math.floor(frame / 4) * 256,
      256,
      256,
      84,
      12 + shake,
      352,
      352,
    );
    for (const effect of effects) particles(c, role, effect);
    if (canvas.dataset.frame !== String(frame)) canvas.dataset.frame = frame;
    if (canvas.dataset.phase !== phase) canvas.dataset.phase = phase;
    const label =
      phase +
      " · " +
      (motion.matches ? "still" : fps + " fps") +
      " · f" +
      frame;
    if (readout && readout.textContent !== label) readout.textContent = label;
  }
  function tick(now) {
    const dt = Math.max(0, Math.min(now - last, 120));
    last = now;
    advance(dt);
    frames++;
    if (now - sample >= 500) {
      fps = Math.round((1000 * frames) / (now - sample));
      frames = 0;
      sample = now;
    }
    draw();
    raf = requestAnimationFrame(tick);
  }
  function sync() {
    cancelAnimationFrame(raf);
    if (motion.matches) {
      effects.length = 0;
      simulation = 0;
      shock = Infinity;
      clock = 0;
      reset(state);
    }
    if (visible && !document.hidden && !motion.matches) {
      last = sample = performance.now();
      frames = 0;
      raf = requestAnimationFrame(tick);
    }
    draw();
  }
  function react() {
    if (motion.matches) return;
    reset(reactions[state]);
    draw();
  }
  function release() {
    if (!active() && phase === "Startled") {
      reset(state);
      draw();
    }
  }
  canvas.onpointerenter = (e) => {
    if (e.pointerType !== "touch") {
      hover = true;
      react();
    }
  };
  canvas.onpointerleave = () => {
    hover = false;
    release();
  };
  canvas.onfocus = () => {
    if (canvas.matches(":focus-visible")) {
      focus = true;
      react();
    }
  };
  canvas.onblur = () => {
    focus = false;
    release();
  };
  function simulate() {
    if (!motion.matches) {
      simulation = 1650;
      react();
    }
  }
  canvas.onclick = () => {
    if (!hover && !focus) simulate();
    else react();
  };
  const resize = new ResizeObserver(() => {
    const size = Math.round(canvas.clientWidth * devicePixelRatio);
    if (size > 0 && size !== canvas.width) {
      canvas.width = canvas.height = size;
      c.setTransform(size / 520, 0, 0, size / 520, 0, 0);
      c.imageSmoothingQuality = "high";
      draw();
    }
  });
  resize.observe(canvas);
  const observer = new IntersectionObserver(([entry]) => {
    visible = entry.isIntersecting;
    sync();
  });
  observer.observe(canvas);
  motion.addEventListener("change", sync);
  document.addEventListener("visibilitychange", sync);
  return {
    destroy() {
      cancelAnimationFrame(raf);
      resize.disconnect();
      observer.disconnect();
      motion.removeEventListener("change", sync);
      document.removeEventListener("visibilitychange", sync);
    },
    react: simulate,
    impact() {
      emit("impact", true);
    },
    set(value) {
      if (state === value) return;
      state = value;
      effects.length = 0;
      shock = Infinity;
      simulation = 0;
      reset(state);
      sync();
    },
  };
}
