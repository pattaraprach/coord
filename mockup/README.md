# Coord owner views

Run `npm ci && npm run build` here. The [private board](../README.md#open-the-private-board) uses `dist-board/board.html` as a template. Only the monitor combines it with private data. Open the resulting `Coord.html` in the private database directory.

## Owner app

The [loopback service](../README.md#open-the-owner-app) uses the same board entry point. Its shell contains no private snapshot. Authenticated reads populate the real views. The [offline copy](../README.md#open-the-private-board) renders the snapshot with write controls absent. Neither imports the demo store.

## Interactive demo

Open `dist/index.html`. The file works offline. All data is synthetic. Reload to reset decisions and read markers. The mockup has no connection to the [local CLI](../README.md).

- Use `/` to search, `j` and `k` to move, `d` to reach a decision and `?` for shortcuts. The filter beside Inbox shows overdue checks, unread items and work that needs you.
- Open Billing export migration. Request a staging check or review the waiver. Undo restores the previous state.
- Open History to acknowledge a report. This grants no authority over work.

The layout follows the split view of [ReUI’s inbox](https://reui.io/blocks/application/app-shell/app-shell-4). It uses the [ReUI badge](https://reui.io/docs/components/base/badge), shadcn controls on Base UI, a Base UI filter menu, Lucide icons, Sonner and system fonts. The Pro block source stays outside this project.

## Owner workspace

Open **Work** for Board, Gantt or List. They use the same filtered tasks. The Board is read-only. A Gantt bar covers the first and last recorded events, including creation when present. It does not estimate effort or promise a finish date. A single event appears as a diamond. Verified issue dates appear separately. The timeline in task details names each source event.

The board uses the ReUI base registry Gantt, Kanban and Timeline with the existing local style utilities. The registry’s unused navigation menu is omitted. Work type and branch conventions are described in [work titles](../docs/work-titles.md). Configure [issue references](../docs/issue-links.md) separately for each project. The owner HTML contains private data. Never distribute it as a [staff board](../docs/plans/0002-shared-workboard.md).

## Staff World experiment

On the Staff page, open **Appearance → 3D World**. The workshop fills the viewport. **Reports** opens the board in a sheet. **Back to world** returns to the same workers. Auto uses the viewer’s local time, switching at 06:00 and 18:00. Music starts muted. Unmute to loop the stereo MP3 copy of *Morning in the Town Square*. Static and the system reduced-motion preference stop movement. The workshop uses each of its three models once. Active workers have priority for the three stations. Open the roster for up to 20 published assignments. If the active count exceeds the visible assignments, the summary shows both counts.

This has a separate build entry. The existing sprite player cannot animate a skinned GLB or share a depth buffer across workers. Three.js loads the rig, React Three Fiber owns one canvas, and Drei handles clip playback and texture reuse. The custom code in [src/world](src/world/) places the stations and maps the public Staff feed to poses. Staff publishes a role, sanitized activity and state. The browser numbers roles and keeps the number while the same session remains in that role. An optional opaque key follows the session through reordering and role changes. Older snapshots and observations without a full session UUID use positional matching within each role. They cannot distinguish identical workers after a reorder.

Running and initializing workers take priority. Explicit blocked or failed signals and completed or done signals drive the corresponding poses. For idle or waiting sessions, a matched task waiting for its owner indicates a block. A live or finished task indicates completion. A merge by itself leaves the worker idle. These poses do not change report status or expose private session IDs, hostnames or worker labels.

The idle eagle walks the terrace, turns to look toward the castle and returns to the easel to stand and think. He repeats this every 30 seconds. Reports and hidden tabs pause his route. When work arrives, the label changes immediately and he turns and walks back from his current position. Further updates during the walk change his destination pose without restarting the walk. The jay and owl alternate between looking around and thinking, get tired after 96 seconds and fall asleep at two minutes. These movements leave the Staff status unchanged. The feed has no individual idle timestamp, so the page times each session from its first idle observation. Changing activity, leaving idle, dropping out of the roster or reloading the page resets that timer.

The jay’s GLB includes UVs for the crest, wing feathers, tail, work clothes, pouch and mallet. [The texture painter](src/world/jay-paint.ts) creates one shared map when the Staff world loads. Its layout follows [the model generator](tools/jay.mjs).

The jay alternates groups of hammer strikes with pauses to inspect the board. The GLB carries the nail position and the timing and strength of each hit. The small 2D sawdust sprites follow the working animation on the same canvas and disappear in Static or reduced motion.

While checking, the owl scans the page, lowers it to study the brass rings, then straightens the parchment and resumes reading.

The three-worker scene targets 60 FPS. The brass armillary on the owl’s desk spins on its own GLB track. The two sets of rings counter-rotate while the base, spindle and equator stay fixed.

The title floats above the scene at a fixed aspect ratio. In World, selecting a worker opens the illustrated roster with that station’s portrait and current activity. Reports and Appearance use the courier. Report details choose a guide by stage and report type, independent of assignment. The portraits and sheet layout live in [story.css](../assets/staff/story.css). Reports and Appearance pause the scene and suspend music until the sheet closes. Worker dialogue stays at the bottom with the crew working above it. The scrollable list shows the task, worker name and status on every entry. Choose an artisan with the arrow keys or the portrait buttons. Extra workers appear only in the roster. Both Staff boards use the same sprite player. Workers sleep after two minutes of continuous idle time. Only the original board’s coordinator retains the lantern and marble stand. Hover, focus or tap an assignment to see a flourish, a wave or a startled wake-up. Static and reduced motion disable these reactions.

Three small swallows share the World canvas. They alternate wingbeats and glides, flare their wings and reach for the blue tiles with their feet. The middle bird turns between neighbours to trade calls. They hop, balance with their tails and take off one at a time. Some visits are silent and still. Static and reduced motion show them perched. The airship and five leaf clusters move within masked windows on the day and night paintings. The sun rises and settles behind the cloud bank during the day. The quill and book crate sit in front of the eagle in both paintings. When changing the paintings, check the roof coordinates in [visits.ts](src/world/visits.ts) and the sky windows and foreground outlines in [guild.ts](src/world/guild.ts).

From the repository root, install with `npm ci --prefix mockup`. After editing the rig or clips, use Node 24 to run `node mockup/tools/guild.mjs`. Rebuild the single-file Staff page with `python3 assets/staff/build.py`. Its compressed World payload travels with the page and is decoded and executed on activation. Run `node verification/staff-world-browser.mjs` with Playwright CLI and WebGL2 available. Rebuild the Coord binary to embed the updated page.
