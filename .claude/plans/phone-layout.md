# Plan: phone layout for Kura

Decided by the main session under the user's standing instruction (everything except the TUI). Branch `fix/phone-layout` from `main` at `2fa224c`.

## Context

The first review found the UI fails on a phone (390x844): `web/app.css` has no `@media` rule and `body { overflow: hidden }` (`app.css:37`). The 250px welcome sidebar (`.w-side`) and the 230px workspace sidebar (`.ws-side`) take most of the width; the layout viewport grows to ~849px and cannot scroll. On the welcome page the connection list is a sliver and the search field is off-screen; in a workspace the toolbar (`.ws-top`) loses the status pill, Safe Mode and Disconnect, and the grid gets ~160px. Also `.w-side-top` keeps 50px of left padding for macOS traffic-light buttons (`app.css:57`), which a web page does not have. Desktop must look exactly as today.

## Decisions

- **One breakpoint:** `@media (max-width: 720px)`. Desktop rules are not touched except removing the 50px traffic-light padding everywhere (`.w-side-top` left padding becomes 12px).
- **Welcome page (≤720px):** `.welcome` stacks vertically (`flex-direction: column`, no `min-height: 420px`). `.w-side` becomes a compact header row: full width, height auto, brand logo shrunk (≈40px) beside the name, the two sidebar buttons and the bottom pill in one wrapping row; `.w-main` takes the rest and scrolls (`.w-list` keeps `overflow: auto`). The `+` / new-group pill and the search field stay visible on the top row (search grows to fill).
- **Workspace (≤720px):**
  - `.ws-side` (tables list) becomes an off-canvas drawer: `position: fixed`, full height under `.ws-top`, width `min(80vw, 300px)`, hidden by default (`transform: translateX(-100%)`), shown when the root has class `ws-drawer-open`; a semi-transparent backdrop closes it on tap. Opening a table from the drawer closes it.
  - `.ws-top` gets a new hamburger button (`☰`, `aria-label="Tables"`, only displayed ≤720px) at its start that toggles `ws-drawer-open`. The toolbar becomes horizontally scrollable (`overflow-x: auto`, items `flex: none`) so Safe Mode, Disconnect and the status pill stay reachable; the status pill drops its `min-width: 300px` on phones.
  - `.ws-main` takes the full width; `.tabs` already scrolls horizontally; `.gridwrap` keeps `overflow: auto` in both directions; `.bottombar` wraps instead of clipping.
- **Modals and menus (≤720px):** `.modal` uses `width: calc(100vw - 20px)`; form grids (`.form`) switch to one column (label above input); `.modal-foot` wraps. Context menus are clamped inside the viewport (JS already positions them; add `max-width: calc(100vw - 16px)` and keep them on screen in the positioning code if it overflows).
- **Body:** keep `overflow: hidden` on desktop; on phones use `overflow: hidden` too but make sure no child exceeds `100vw` (the check below measures `scrollWidth`).
- **Touch:** rows and buttons in the drawer and welcome list get at least 40px tap height on phones. Right-click actions (connection context menu) also open on long-press (`contextmenu` already fires on long-press in mobile Chrome/Safari; verify, and if not, add a 500ms touch-hold handler that calls the same menu function).
- Out of scope: redesigning desktop, new features, the TUI.

## Files

`web/app.css` (media block, padding fix), `web/app.js` (hamburger button, drawer toggle and backdrop, close-on-open-table, long-press only if needed, menu clamping), `web/index.html` only if needed. No Rust change.

## Done means

1. `cargo build` (the assets are embedded) with no warnings, `cargo test` still green.
2. Browser at 390x844 (phone) and 1440x900 (desktop), `chrome-headless`, app with `--demo --no-open --port 4670 --data-dir <fresh temp>`; screenshots of: welcome, connection dialog, workspace with drawer closed, drawer open, a table grid, SQL editor with a result, the Safe Mode menu, a modal (restore) — on phone; and welcome + workspace + table on desktop to show no regression. On phone, `document.documentElement.scrollWidth <= 390` on every screen, and Safe Mode, Disconnect and the search field are reachable (clickable) on phone. Run the phone walk 3 times.
3. `reviewer` with the `design-review` skill judges phone and desktop and gives a ship verdict; P0/P1 design findings are fixed before commit.
