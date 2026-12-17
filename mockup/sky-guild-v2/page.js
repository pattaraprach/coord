import { roles, player, loaded } from "./player.js";
const $ = (s) => document.querySelector(s);
function add(parent, tag, text = "", cls = "") {
  const el = document.createElement(tag);
  el.textContent = text;
  el.className = cls;
  parent.append(el);
  return el;
}
const THEMES = {
  "sky-guild": "Sky Guild",
  simple: "Simple",
  starlight: "Starlight Keep",
  paper: "Parchment Clean",
};
const storage = "rsh.staff.preview.theme";
function apply(id) {
  document.documentElement.dataset.theme = id;
  for (const b of $("#choices").children)
    b.setAttribute("aria-pressed", b.dataset.pickTheme === id);
}
for (const [id, name] of Object.entries(THEMES)) {
  const b = add($("#choices"), "button", "", "skin-choice");
  b.dataset.pickTheme = id;
  const scene = add(b, "span", "", "skin-scene");
  scene.dataset.theme = id;
  scene.ariaHidden = "true";
  const rail = add(scene, "span", "", "skin-rail"),
    sheet = add(scene, "span", "", "skin-sheet");
  add(sheet, "b", "Aa");
  for (let i = 0; i < 3; i++) {
    add(rail, "i");
    add(sheet, "i");
  }
  add(b, "span", name);
  b.onclick = () => {
    apply(id);
    try {
      localStorage.setItem(storage, id);
    } catch {
      $("[role=status]").textContent = "Your selection will reset on reload.";
    }
  };
}
let saved;
try {
  saved = localStorage.getItem(storage);
} catch {}
apply(Object.hasOwn(THEMES, saved) ? saved : "sky-guild");
$("#appearance").onclick = () => $("#themes").showModal();
for (const close of document.querySelectorAll(".close"))
  close.onclick = () => close.parentElement.close();
const states = ["Working", "Idling", "Slacking"];
const players = [],
  selects = [];
function options(select) {
  states.forEach((s) => add(select, "option", s));
}
options($("#all"));
$("#all").onchange = (e) => {
  if (e.target.value)
    players
      .slice(1)
      .forEach((p, i) => p.set((selects[i + 1].value = e.target.value)));
};
$("#debug").onchange = (e) =>
  $("#crew").classList.toggle("debug", e.target.checked);
$("#burst").onclick = () => players.forEach((p) => p.impact());
$("#hover").onclick = () => players.forEach((p) => p.react());
const stages = [
  "Received",
  "Being worked on",
  "Being checked",
  "Almost ready",
  "Ready to use",
];
function seal(parent, i, kind = "done") {
  const img = add(parent, "img", "", "seal " + kind);
  img.alt = "";
  img.src =
    "assets/" +
    ["received", "working", "checking", "almost-ready", "ready"][i] +
    (kind === "pending" ? "-outline" : "") +
    ".svg";
  return img;
}
for (const [j, label] of ["", "Stamped", "Active", "Pending"].entries()) {
  add($("#strip"), "small", label);
  stages.forEach((s, i) =>
    j
      ? seal($("#strip"), i, ["", "done", "active", "pending"][j])
      : add($("#strip"), "b", s),
  );
}
matchMedia("(prefers-reduced-motion: reduce)").addEventListener(
  "change",
  (e) => {
    if (e.matches) document.getAnimations().forEach((a) => a.cancel());
  },
);
function press(parent) {
  if (matchMedia("(prefers-reduced-motion: reduce)").matches) return;
  parent
    .querySelectorAll(".done")
    .forEach((el, i) =>
      el.animate(
        [
          { transform: "scale(1.48) rotate(-17deg)", opacity: 0 },
          { transform: "scale(.86)", offset: 0.68 },
          { transform: "scale(1)" },
        ],
        { duration: 330, delay: i * 105, fill: "backwards" },
      ),
    );
}
$("#replay").onclick = () => press($("#strip"));
const data = [
  [
    0,
    "Airport pickup time missing from the arrival list",
    "The morning arrival list leaves the pickup time blank for shared transfers.",
  ],
  [
    1,
    "Group booking emails by verified party",
    "Keep each party’s confirmations in one thread so staff can find the latest voucher.",
  ],
  [
    2,
    "Package transfers can select the smallest vehicle",
    "Check seat and luggage capacity before assigning a van.",
  ],
  [
    3,
    "Transfer report shows van and sedan totals separately",
    "The export now splits vehicle totals so dispatch can reconcile the morning run.",
  ],
  [
    4,
    "Save refreshes bookings after a colleague’s change",
    "The latest booking details now appear immediately after you save.",
  ],
  [
    2,
    "Remove retired transfer bag counts",
    "Hide the old luggage fields on the airport transfer form.",
  ],
  [
    3,
    "Manage Airport Rep shows a border around the assigned card",
    "Highlight the assigned representative when several guides share a shift.",
  ],
  [
    1,
    "Returning to a booking resets the room type",
    "Keep the selected room when staff return from the payments screen.",
  ],
  [
    4,
    "Same-date trip moves keep confirmed transfers",
    "Moving the departure time now preserves confirmed rides.",
  ],
  [
    0,
    "Add supplier phone numbers to the daily manifest",
    "Include a contact number alongside each hotel.",
  ],
  [
    1,
    "Show child ages on hotel vouchers",
    "Include ages for every child in the room allocation.",
  ],
  [
    2,
    "New transfer supplier missing from booking assignment",
    "Verify that new suppliers appear immediately after registration.",
  ],
];
function details([stage, title, desc]) {
  $("#heading").textContent = title;
  $("#description").textContent = desc;
  const track = $("#track");
  track.replaceChildren();
  for (const i of [0, 1, 2, stage === 3 ? 3 : 4]) {
    const cell = add(track, "div"),
      kind =
        i < stage || stage === 4 ? "done" : i === stage ? "active" : "pending";
    seal(cell, i, kind);
    add(cell, "b", stages[i]);
    add(
      cell,
      "small",
      kind === "done"
        ? i === 4
          ? "SEALED"
          : "Complete"
        : kind === "active"
          ? "In progress"
          : "Not yet",
    );
  }
  $("#note").textContent = [
    "Your report is in the queue.",
    "The workshop is preparing a change.",
    "The inspector is checking the change.",
    "Checks passed. Waiting for release.",
    "Live in RSH ERP.",
  ][stage];
  $("#report").showModal();
  press(track);
}
let filter = -1;
function render() {
  const grid = $("#grid");
  grid.replaceChildren();
  Array.from($("nav").children).forEach((b, i) =>
    b.setAttribute("aria-pressed", i === filter + 1),
  );
  data.forEach((row, index) => {
    const [stage, title] = row;
    if (
      (filter >= 0 && filter !== stage) ||
      !title
        .toLowerCase()
        .includes($("[type=search]").value.toLowerCase().trim())
    )
      return;
    const b = add(grid, "button", "", "paper card");
    b.dataset.stage = stage;
    b.onclick = () => details(row);
    const line = add(b, "span", "", "meta"),
      bug = [0, 4, 7, 11].includes(index);
    const icon = add(line, "img");
    icon.src = "assets/icon-" + (bug ? "bug" : "idea") + ".webp";
    icon.alt = bug ? "Bug" : "Idea";
    add(line, "span", "ERP–" + (1848 - index));
    add(line, "span", "Updated " + (index + 1) + "h ago");
    add(b, "strong", title);
    const pill = add(b, "span", "", "pill");
    seal(pill, stage);
    add(pill, "span", stages[stage]);
  });
  if (!grid.childElementCount) add(grid, "p", "No matching reports.");
}
["All reports", ...stages].forEach(
  (s, i) =>
    (add($("nav"), "button", s).onclick = () => {
      filter = i - 1;
      render();
    }),
);
$("[type=search]").oninput = render;
render();
await loaded;
roles.forEach((role, i) => {
  const box = add($("#crew"), "div"),
    name = ["Coordinator", "Fixer", "Checker", "Builder"][i];
  const canvas = add(box, "canvas");
  canvas.width = canvas.height = 520;
  canvas.tabIndex = 0;
  canvas.role = "button";
  canvas.ariaLabel = name + " reaction";
  canvas.onkeydown = (e) => {
    if (["Enter", " "].includes(e.key)) {
      e.preventDefault();
      canvas.click();
    }
  };
  const label = add(box, "label", name),
    select = add(label, "select");
  options(select);
  select.value = states[[0, 0, 1, 2][i]];
  const meter = add(box, "output");
  meter.setAttribute("aria-live", "off");
  const p = player(canvas, role, select.value, meter);
  selects.push(select);
  players.push(p);
  select.onchange = () => {
    p.set(select.value);
    if (i) $("#all").value = "";
  };
});
