const world = $("#staff-world");
const viewSwitch = $("#world-switch");
const viewKey = "coord.staff.world";
let worldEnabled = false;

const castButtons = new Map();
let castPaused = false;
const roleBird = { builder: "Jay", checker: "Owl", fixer: "Eagle" };
let selectedArtisan;
let workshopCast = {};
function birdFor(worker) {
  return workshopCast[worker.key] ?? roleBird[worker.role];
}

function statusFor(worker) {
  if (worker.liveAction) return worker.liveAction;
  return worker.role === "checker" && worker.working
    ? "Checking" : worker.state[0].toUpperCase() + worker.state.slice(1);
}

function activityFor(worker) {
  return worker.activity || {
    idle: "Ready for the next task.", blocked: "Blocked.", completed: "Work complete.",
  }[worker.state];
}

function selectArtisan(worker) {
  const changed = selectedArtisan !== worker.key;
  selectedArtisan = worker.key;
  const portrait = $("#worker-portrait");
  const bird = birdFor(worker);
  portrait.dataset.state = worker.state;
  if (portrait.dataset.bird !== bird) {
    portrait.dataset.bird = bird;
    if (roster.open && world.querySelector('.guild-frame[data-moving="true"]')) {
      portrait.animate([{opacity: 0.35, translate: "-12px 0"}, {opacity: 1, translate: "0 0"}], {duration: 230, easing: "ease-out"});
    }
  }
  $("#worker-name").textContent = worker.name;
  $("#worker-status span").textContent = statusFor(worker);
  $("#worker-status").dataset.state = worker.state;
  const task = $("#worker-task");
  const activity = activityFor(worker);
  if (changed || task.textContent !== activity) {
    task.textContent = activity;
    task.scrollTop = 0;
  }
  for (const [id, entry] of castButtons) {
    entry.chip.setAttribute("aria-pressed", String(id === worker.key));
  }
}

function syncCast(cast) {
  workshopCast = cast;
  const current = state.workers.find(worker => worker.key === selectedArtisan);
  if (roster.open && current) selectArtisan(current);
}

function renderCast() {
  const focused = rosterList.contains(document.activeElement) ? document.activeElement : null;
  const workers = new Map(state.workers.map(worker => [worker.key, worker]));
  for (const [key, entry] of castButtons) {
    if (!workers.has(key)) {
      entry.bird?.destroy();
      entry.chip.remove();
      castButtons.delete(key);
    }
  }

  let position = 0;
  for (const worker of workers.values()) {
    const { key, name } = worker;
    if (!castButtons.has(key)) {
      const chip = add(rosterList, "button", "", "worker-chip");
      chip.type = "button";
      const icon = add(chip, "canvas", "", "cast-sprite");
      icon.setAttribute("aria-hidden", "true");
      const task = add(chip, "span", "", "cast-task");
      task.id = "cast-task-" + key;
      chip.setAttribute("aria-describedby", task.id);
      const label = add(chip, "span", "", "worker-role");
      chip.onclick = () => selectArtisan(state.workers.find(w => w.key === key));
      castButtons.set(key, {chip, icon, task, label});
    }
    const entry = castButtons.get(key);
    const {chip, icon, task, label} = entry;
    const sibling = rosterList.children[position++];
    if (chip !== sibling) rosterList.insertBefore(chip, sibling);
    if (coordinator) {
      const mode = workerMode(worker);
      if (entry.role !== worker.role) {
        entry.bird?.destroy();
        entry.role = worker.role;
        entry.bird = player(icon, worker.role, mode, undefined, {
          trigger: chip, paused: castPaused, offset: Math.random() * 1500,
        });
      } else entry.bird.set(mode);
    }
    task.textContent = activityFor(worker);
    const status = " · " + statusFor(worker);
    label.textContent = name;
    add(label, "span", status);
    chip.dataset.state = worker.state;
    chip.setAttribute("aria-label", name + status);
  }
  const current = workers.get(selectedArtisan) ?? state.workers[0];
  if (current) selectArtisan(current);
  if (focused && document.activeElement !== focused) {
    const target = focused.isConnected ? focused : castButtons.get(selectedArtisan)?.chip;
    target?.focus({ preventScroll: true });
  }
}

function openWorkshop(key, paused = false) {
  castPaused = paused;
  selectedArtisan = key;
  $("#worker-task").scrollTop = 0;
  renderRoster();
  roster.showModal();
  if (!worldEnabled) return;
  updateWorld();
  const button = castButtons.get(selectedArtisan)?.chip;
  if (button) {
    button.focus({ preventScroll: true });
    button.scrollIntoView({ block: "nearest" });
  }
}

rosterList.addEventListener("keydown", event => {
  if (!worldEnabled || !event.key.startsWith("Arrow")) return;
  const items = [...rosterList.children];
  const columns = getComputedStyle(rosterList).gridTemplateColumns.split(" ").length;
  const step = {ArrowLeft: -1, ArrowRight: 1, ArrowUp: -columns, ArrowDown: columns}[event.key];
  if (!step || !items.length) return;
  event.preventDefault();
  const next = items[(items.indexOf(event.target) + step % items.length + items.length) % items.length];
  next.focus();
  next.click();
});

roster.addEventListener("close", () => {
  for (const {chip, bird} of castButtons.values()) {
    bird?.destroy();
    chip.remove();
  }
  castButtons.clear();
});

const sheet = $("#report-sheet");
const board = $(".app-shell");
const details = $("#modal-backdrop");
function openReports() {
  sheet.append(board, details);
  sheet.showModal();
  updateWorld();
}

function restoreBoard() {
  sheet.after(board);
  $(".guild-footer").after(details);
}
sheet.addEventListener("close", () => {
  restoreBoard();
  updateWorld();
});

function dismissStory(panel, finish) {
  if (panel.classList.contains("is-leaving")) return;
  if (!worldEnabled) return finish();
  panel.classList.add("is-leaving");
  const exit = panel.getAnimations().find(animation => animation.animationName === "close-ledger");
  function done() {
    panel.classList.remove("is-leaving");
    finish();
  }
  if (exit) exit.finished.then(done, done);
  else done();
}

for (const panel of [roster, $("#themes"), sheet]) {
  const dismiss = () => dismissStory(panel, () => panel.close());
  const button = panel === sheet ? $("#world-return") : panel.querySelector(".guild-close");
  button.onclick = dismiss;
  panel.addEventListener("cancel", event => {
    if (!worldEnabled) return;
    event.preventDefault();
    dismiss();
  });
}

let loading;
async function loadWorld() {
  const bytes = Uint8Array.from(atob($("#world-bundle").textContent), (c) => c.charCodeAt(0));
  const stream = new Blob([bytes]).stream().pipeThrough(new DecompressionStream("gzip"));
  const script = document.createElement("script");
  script.textContent = await new Response(stream).text();
  document.head.append(script);
  script.remove();
  if (!window.StaffWorld) throw Error("World module unavailable");
  $("#world-bundle").remove();
}

function updateWorld() {
  if (worldEnabled && !window.StaffWorld) {
    loading ??= loadWorld()
      .then(updateWorld)
      .catch(() => {
        worldEnabled = false;
        viewSwitch.checked = false;
        loading = undefined;
        $("#themes [role=status]").textContent = "The 3D workshop could not load.";
        if (coordinator) renderPreview();
      });
    return;
  }
  if (!worldEnabled && sheet.open) {
    sheet.close();
    restoreBoard();
  }
  document.body.classList.toggle("world-on", worldEnabled);
  world.hidden = !worldEnabled;
  $("#workshop-strip").hidden = worldEnabled;
  window.StaffWorld?.update(
    world,
    worldEnabled
      ? {
          workers: state.workers,
          swallowSeq: state.swallowSeq || 0,
          openRoster: openWorkshop,
          syncCast,
          truncated: state.workersActive > state.workers.filter(worker => worker.working).length,
          openReports,
          covered: sheet.open || $("#themes").open,
          appearance: () => {
            $("#appearance").click();
            updateWorld();
          },
        }
      : null,
  );
}

function setupWorld() {
  for (const panel of [roster, $("#themes")]) {
    panel.addEventListener("close", () => {
      if (worldEnabled) updateWorld();
    });
  }
  try {
    worldEnabled = localStorage.getItem(viewKey) === "on";
  } catch {}
  viewSwitch.checked = worldEnabled;
  viewSwitch.onchange = () => {
    worldEnabled = viewSwitch.checked;
    updateWorld();
    if (coordinator) renderPreview();
    try {
      localStorage.setItem(viewKey, worldEnabled ? "on" : "off");
    } catch {
      $("#themes [role=status]").textContent = "Your selection will reset on reload.";
    }
  };
  updateWorld();
}
