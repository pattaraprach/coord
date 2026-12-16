# Coord owner workspace

Use the overview to decide what needs the owner, what is blocked, what will ship next and who is working. Keep the first answer above the fold. A busy overview must fit two viewport heights at laptop and phone sizes. Show a sample with a route to the complete list. Never hide overflow to meet the limit.

## Composition

The navigation rail holds the project and current coordinator. Keep the header narrow. Put Appearance next to refresh. A quiet background separates the summary, owner tasks, release blockers and feature trains. Keep release and merge order together in a right rail. In narrow views switch between owner tasks, blockers and release. The worker strip opens the full roster. Keep handoff and stale-source failures visible. Put diagnostics and coordinator controls in Operations.

## Appearance

Studio uses white surfaces on a cool grey canvas with dark ink and indigo actions. Use the operating system font for data. Maintain the meaning of warning, blocked, failed and verified colors, plus text or icons for each state. Keep dates, counts and queue positions aligned. Show an unknown target explicitly.

The [picker](mockup/src/appearance/Appearance.tsx) lists themes. Add one name there and a matching lowercase [skin](mockup/src/appearance/skins.css). Use the same surface, copy, display, button, status and rail tokens for previews, dialogs and pages. Keep the worker status independent of the theme. Remember custom running and idle character images for each theme on this browser. The original running animation loops. Idle responds to hover. Respect reduced motion.

Build from the repository root with `npm run build --prefix mockup`. Run `node verification/theme-browser.mjs` with Playwright CLI installed. Test mobile navigation, release details, worker art, and real work with long task titles after layout changes.

The header holds question counts, pass issues and trial expiry. Overview shows the Bangkok summary schedule, the last saved comparison and the first four pinned work items. Open Pinned to manage the full set. Personal overrides are local to the browser and project. Missing tasks stay visible until unpinned. Show feature train age from the latest task change, push or merge. The time of a board refresh does not measure progress.
