# Coord inbox mockup

Open `dist/index.html` after running `npm ci && npm run build` from this directory. The file works offline. All data is synthetic. Reload to reset decisions and read markers. The mockup has no connection to the [local CLI](../README.md).

- Use `/` to search, `j` and `k` to move, `d` to reach a decision and `?` for shortcuts. The filter beside Inbox shows overdue checks, unread items and work that needs you.
- Open Billing export migration. Request a staging check or review the waiver. Undo restores the previous state.
- Open History to acknowledge a report. This grants no authority over work.

The layout follows the split view of [ReUI’s inbox](https://reui.io/blocks/application/app-shell/app-shell-4). It uses the [ReUI badge](https://reui.io/docs/components/base/badge), shadcn controls on Base UI, a Base UI filter menu, Lucide icons, Sonner and system fonts. The Pro block source stays outside this project.
