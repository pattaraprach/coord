const motion = matchMedia("(prefers-reduced-motion: reduce)");
const art = {};
export const roles = ["artisan", "fixer", "checker", "builder"];
export const loaded = Promise.all(
  [...roles, "anvil", "plinth", "lantern"].map(async (name) => {
    const img = (art[name] = new Image());
    img.src = "assets/" + name + (name === "lantern" ? ".svg" : ".webp");
    await img.decode();
  }),
);
// Time, hammer angle, crouch, head tilt, wing extension. Contact is at 620 ms.
const keys = [
  [0, 0.14, 0, 0, 0],
  [210, -0.12, 4, 0.05, 0.06],
  [420, -0.8, -12, -0.15, 0.33],
  [510, -0.87, -14, -0.18, 0.38],
  [570, 0.14, -7, 0.03, 0.15],
  [620, 1.23, 15, 0.21, -0.16],
  [680, 1.21, 19, 0.25, -0.18],
  [765, 0.68, 4, 0.14, 0.06],
  [860, 0.82, 7, 0.16, 0],
  [1060, 0.22, 0, 0.07, 0.03],
  [1320, 0.15, 2, 0.16, 0.02],
  [1560, 0.14, 0, 0, 0],
];
function pose(t) {
  const i = keys.findIndex((k) => k[0] > t),
    a = keys[i - 1],
    b = keys[i];
  return a
    .slice(1)
    .map((v, j) => v + ((b[j + 1] - v) * (t - a[0])) / (b[0] - a[0]));
}
const { sin, cos, PI, exp } = Math;
export function player(canvas, role, initial, readout) {
  const c = canvas.getContext("2d"),
    atlas = art[role],
    lead = role === "artisan",
    owl = role === "checker",
    tea = role === "builder";
  const [ex, ey, w, h] = {
    artisan: [128, 56, 25, 27],
    fixer: [150, 76, 25, 30],
    checker: [137, 84, 27, 28],
    builder: [151, 80, 32, 18],
  }[role];
  let state = initial,
    time = roles.indexOf(role) * 370,
    reaction = -1,
    age = 2000,
    visible = false,
    raf,
    last,
    frame = 0,
    frames = 0,
    sample = 0,
    fps = 0,
    celebrate = false;
  function joint(x, y, r, sx, sy, paint) {
    c.save();
    c.translate(x, y);
    c.rotate(r);
    c.scale(sx, sy);
    c.translate(-x, -y);
    paint();
    c.restore();
  }
  function layer(n, sheet = atlas) {
    c.drawImage(
      sheet,
      (n % 3) * 340,
      Math.floor(n / 3) * 360,
      340,
      360,
      0,
      0,
      340,
      360,
    );
  }
  function glow(x, y, r, alpha) {
    const g = c.createRadialGradient(x, y, 0, x, y, r);
    g.addColorStop(0, "rgba(255,245,150," + alpha + ")");
    g.addColorStop(1, "rgba(255,137,12,0)");
    c.fillStyle = g;
    c.fillRect(x - r, y - r, 2 * r, 2 * r);
  }
  function glyph(str, x, y, size, color = "#fff4ae") {
    c.font = "bold " + size + "px Georgia";
    c.lineWidth = 4;
    c.strokeStyle = "#73401e";
    c.strokeText(str, x, y);
    c.fillStyle = color;
    c.fillText(str, x, y);
  }
  function burst(big = true) {
    age = 0;
    celebrate = big;
  }
  function draw() {
    const active = reaction >= 0,
      caught = active && state === "Slacking",
      wave = active && state === "Idling";
    const asleep = !active && state === "Slacking",
      work = state === "Working" || caught;
    const t = active ? reaction : time,
      breath = sin(time * 0.0026),
      beat = (active ? t * 2 : time) % 1560;
    const jump = active
      ? sin(PI * Math.min(1, t / (wave ? 510 : 292))) * (caught ? 68 : 32)
      : 0;
    const [angle, bend, tilt, wing] = work
      ? pose(beat)
      : [
          asleep ? 0.65 : 0.32,
          asleep ? 19 + 6 * breath : 4 * breath,
          asleep ? 0.24 + 0.08 * breath : 0.12 * sin(time * 0.0017),
          0.06 * breath,
        ];
    const shock = exp(-age / 145),
      x = lead ? 283 : 346,
      y = lead ? 188 : 233;
    c.clearRect(0, 0, 520, 520);
    c.save();
    c.translate(lead ? 76 : 57, lead ? 94 : 81);
    if (!lead) c.scale(0.84, 0.84);
    const sway =
      0.028 * sin(time / 800) + 0.38 * sin(age / 78) * exp(-age / 340);
    joint(lead ? 350 : 452, -100, sway, 1, 1, () => {
      const lx = lead ? 350 : 452;
      glow(lx, 17, 76, 0.53 + shock * 0.4);
      c.drawImage(art.lantern, lx - 29, -100, 58, 155);
    });
    for (let i = 0; i < 14; i++) {
      c.fillStyle = "rgba(255,255,215,.8)";
      c.beginPath();
      c.arc(
        ((i * 137) % 470) - 30 + sin(time / 810 + i) * 13,
        300 - ((time * 0.034 + i * 61) % 350),
        (i % 3) + 1,
        0,
        2 * PI,
      );
      c.fill();
    }
    const floor = lead ? 283 : 348;
    c.drawImage(art.plinth, lead ? 0 : 24, floor, lead ? 340 : 415, 220);
    c.save();
    c.translate(0, -jump);
    joint(150, floor, 0, 1 + bend / 465, 1 - bend / floor, () => {
      // Underpainting at shoulder, neck and wrist
      c.fillStyle = tea ? "#c79352" : owl ? "#537e71" : "#724126";
      c.beginPath();
      c.ellipse(
        lead ? 143 : 165,
        lead ? 168 : 207,
        lead ? 54 : 74,
        lead ? 54 : 88,
        0,
        0,
        2 * PI,
      );
      c.fill();
      const px = lead ? 208 : 240,
        py = lead ? 145 : 203;
      const sleeve = c.createLinearGradient(px - 12, py - 13, px + 12, py + 13);
      sleeve.addColorStop(0, owl ? "#1b4545" : "#182f51");
      sleeve.addColorStop(0.45, tea ? "#ffdf97" : owl ? "#9ec8a2" : "#81c6ff");
      sleeve.addColorStop(1, owl ? "#224e48" : "#16365b");
      c.strokeStyle = sleeve;
      c.lineWidth = lead ? 31 : 39;
      c.lineCap = "round";
      c.beginPath();
      c.moveTo(px - 35, py + 23);
      c.lineTo(px + (owl ? 23 : 9), py - 2);
      c.stroke();
      layer(0);
      joint(lead ? 146 : 173, lead ? 122 : 148, tilt, 1, 1, () => {
        layer(1);
        const blink =
          asleep || time % 3410 < 115 || (work && beat > 604 && beat < 703);
        if (blink) {
          c.strokeStyle = "#30212a";
          c.lineWidth = 5;
          c.lineCap = "round";
          for (const dx of [0, lead ? 39 : owl ? 68 : tea ? 61 : 42]) {
            const yy =
              ey +
              (dx ? (role === "fixer" ? -9 : tea ? -5 : -6) : 0) +
              h * 0.55;
            c.beginPath();
            c.moveTo(ex + dx, yy);
            c.quadraticCurveTo(ex + dx + w / 2, yy + 10, ex + dx + w - 3, yy);
            c.stroke();
          }
        } else {
          const scale = caught && t < 520 ? 1.25 : 1;
          c.drawImage(
            atlas,
            680,
            360,
            w,
            h,
            ex + sin(time / 710) * 1.6,
            ey,
            w * scale,
            h * scale,
          );
          c.drawImage(
            atlas,
            730,
            360,
            w,
            h,
            ex + (lead ? 39 : owl ? 68 : tea ? 61 : 42),
            ey - (role === "fixer" ? 9 : tea ? 5 : 6),
            w,
            h,
          );
          if (active) glyph("✦", ex + 9, ey + 10, 16);
        }
        joint(
          ex + w,
          ey + h,
          0.07 * breath,
          1,
          asleep ? 0.63 : active ? 1.18 : 1 + 0.12 * sin(t / 95),
          () => layer(4),
        );
      });
      joint(
        lead ? 115 : 123,
        lead ? 154 : 190,
        wing + (wave ? 0.96 + 0.32 * sin(t / 66) : jump / 96),
        asleep ? 0.82 : 1,
        1,
        () => layer(2),
      );
      if (tea && !work)
        joint(230, 219, asleep ? -0.12 : -0.26, 1, 1, () => layer(3));
      else
        joint(px, py, owl ? angle * 0.72 : angle, 1, 1, () => {
          if (tea) {
            c.save();
            c.translate(32, 58);
            layer(3, art.artisan);
            c.restore();
          } else layer(3);
        });
    });
    c.restore();
    const recoil = shock * 10 * sin(age / 31);
    c.save();
    c.translate(lead ? 0 : 31, lead ? recoil : recoil - 17);
    if (!lead) c.scale(1.33, 1.33);
    c.drawImage(art.anvil, 0, 0);
    c.restore();
    // A loose order sheet lifts off the bench.
    joint(x - 56, y, shock * 0.28 * sin(age / 37), 1, 1, () => {
      c.fillStyle = "#fff0bc";
      c.strokeStyle = "#9a5c27";
      c.lineWidth = 2;
      c.beginPath();
      c.moveTo(x - 69, y - 3);
      c.lineTo(x + 24, y - 5);
      c.lineTo(x + 34, y + 6);
      c.lineTo(x - 59, y + 8);
      c.closePath();
      c.fill();
      c.stroke();
    });
    if (asleep)
      for (let i = 0; i < 3; i++) {
        const p = (time / 2100 + i / 3) % 1;
        glyph("z", ex + 82 + 60 * p, ey - 95 * p, 26 + 22 * p, "#fff");
      }
    if (caught && t < 550) glyph("!", ex + 104, -9, 60);
    if (wave) glyph("✦", 42, 80 + 12 * breath, 50);
    if (age < 1000) {
      glow(x, y, 160, 0.93 * shock);
      glow(x, y, 45, shock);
      const u = age / 1000;
      c.globalAlpha = 1 - u;
      for (let i = 0; i < (celebrate ? 46 : 22); i++) {
        const vx = sin(i * 43) * 205,
          vy = 125 + ((i * 83) % 290);
        const xx = x + vx * u,
          yy = y - vy * u + 340 * u * u;
        c.strokeStyle = i % 2 ? "#ff8d17" : "#fff9af";
        c.lineWidth = 3 + (i % 4);
        c.beginPath();
        c.moveTo(xx, yy);
        c.lineTo(xx - vx * 0.047, yy + (vy - 680 * u) * 0.047);
        c.stroke();
        if (i % 7 === 0) glyph("✦", xx, yy, 18);
        if (i < 7) {
          c.fillStyle = "#fff9dc99";
          c.beginPath();
          c.arc(x + vx * u, y - 54 * u, 4 + 12 * u, 0, PI * 2);
          c.fill();
        }
      }
    }
    if (caught && t < 800)
      for (let i = 0; i < 9; i++) {
        const a = i * 2.4;
        c.fillStyle = i % 2 ? "#fff" : "#70cfff";
        c.beginPath();
        c.ellipse(
          142 + cos(a) * (102 + t * 0.17),
          100 + sin(a) * 100 + t * 0.12,
          6,
          17,
          a + t / 150,
          0,
          PI * 2,
        );
        c.fill();
      }
    c.restore();
    const phase = active
      ? caught
        ? "Scramble"
        : wave
          ? "Wave"
          : "Double strike"
      : state;
    if (canvas.dataset.phase !== phase) canvas.dataset.phase = phase;
    if (
      !readout.parentElement.parentElement.classList.contains("debug") &&
      !motion.matches
    )
      return;
    readout.textContent =
      phase +
      " · " +
      (motion.matches ? "still" : fps + " fps") +
      " · f" +
      frame;
  }
  function tick(now) {
    const dt = Math.max(0, Math.min(100, now - last));
    last = now;
    age += dt;
    const fast = reaction >= 0,
      old = fast ? reaction * 2 : time;
    time += dt;
    if (fast) reaction += dt;
    if (
      (state === "Working" || (fast && state === "Slacking")) &&
      old % 1560 < 620 &&
      (old % 1560) + dt * (fast ? 2 : 1) >= 620
    ) {
      burst(fast);
      age = ((old % 1560) + dt * (fast ? 2 : 1) - 620) / (fast ? 2 : 1);
    }
    if (reaction >= 1560) {
      reaction = -1;
      time = 0;
    }
    frames++;
    frame++;
    if (now - sample >= 500) {
      fps = Math.round((frames * 1000) / (now - sample));
      frames = 0;
      sample = now;
    }
    draw();
    raf = requestAnimationFrame(tick);
  }
  function sync() {
    cancelAnimationFrame(raf);
    reaction = -1;
    age = 2000;
    if (motion.matches) time = 220;
    last = sample = performance.now();
    frames = 0;
    if (visible && !document.hidden && !motion.matches)
      raf = requestAnimationFrame(tick);
    draw();
  }
  new IntersectionObserver(([entry]) => {
    visible = entry.isIntersecting;
    sync();
  }).observe(canvas);
  motion.addEventListener("change", sync);
  document.addEventListener("visibilitychange", sync);
  function react() {
    if (motion.matches) return;
    reaction = 0;
    draw();
  }
  canvas.onpointerenter = (e) => {
    if (e.pointerType !== "touch") react();
  };
  canvas.onfocus = react;
  canvas.onclick = react;
  return {
    react,
    impact() {
      if (!motion.matches) burst();
    },
    set(value) {
      state = value;
      time = 0;
      sync();
    },
  };
}
