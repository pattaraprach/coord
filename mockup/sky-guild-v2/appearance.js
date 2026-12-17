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
export function setupAppearance(storage, onChange) {
  function apply(id) {
    document.documentElement.dataset.theme = id;
    onChange(id);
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
        $("#themes [role=status]").textContent =
          "Your selection will reset on reload.";
      }
    };
  }
  let saved;
  try {
    saved = localStorage.getItem(storage);
  } catch {}
  apply(Object.hasOwn(THEMES, saved) ? saved : "sky-guild");
  $("#appearance").onclick = () => $("#themes").showModal();
}
