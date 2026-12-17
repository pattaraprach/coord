const reduced = matchMedia("(prefers-reduced-motion: reduce)");
reduced.addEventListener("change", () => {
  if (reduced.matches)
    document
      .querySelectorAll(".seal")
      .forEach((el) => el.getAnimations().forEach((a) => a.cancel()));
});
export function press(parent) {
  if (reduced.matches) return;
  parent.querySelectorAll(".seal.done,.seal.active").forEach((el, i) => {
    const delay = i * 125;
    el.getAnimations().forEach((a) => a.cancel());
    el.animate(
      [
        {
          transform: "translateY(-14px) scale(1.46) rotate(-14deg)",
          opacity: 0,
        },
        { transform: "translateY(2px) scale(.88)", opacity: 1, offset: 0.65 },
        { transform: "scale(1.04)", offset: 0.84 },
        { transform: "scale(1)" },
      ],
      { duration: 320, delay, fill: "backwards" },
    );
    if (el.classList.contains("active")) {
      const socket = el.parentElement;
      socket.style.setProperty("--landing", delay + 200 + "ms");
      socket.classList.remove("arrival");
      void socket.offsetWidth;
      socket.classList.add("arrival");
    }
  });
}
