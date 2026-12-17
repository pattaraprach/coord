import { setupAppearance } from "./appearance.js";
import { press } from "./stamps.js";
import { roles, player, loadSprites } from "./sky-guild-player.mjs";
const $ = (s) => document.querySelector(s);
function add(parent, tag, text = "", cls = "") {
  const el = document.createElement(tag);
  el.textContent = text;
  el.className = cls;
  parent.append(el);
  return el;
}
setupAppearance("rsh.staff.preview.theme", () => {});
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
  const target =
    kind === "active" ? add(parent, "div", "", "seal-socket") : parent;
  const img = add(target, "img", "", "seal " + kind);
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
await loadSprites({
  ...Object.fromEntries(
    roles.map((role) => [role, "assets/sprites/" + role + "-sheet.webp"]),
  ),
  lantern: "assets/lantern.svg",
  plinth: "assets/plinth.webp",
});
roles.forEach((role, i) => {
  const box = add($("#crew"), "div"),
    name = ["Coordinator", "Fixer", "Checker", "Builder"][i];
  const canvas = add(box, "canvas");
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
