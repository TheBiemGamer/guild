---
name: Guild
description: "A Windows and Linux launcher for Steam, Epic, GOG and Amazon Games libraries. Dark glass over the last-played game's art."
colors:
  bg: "#0e0e14"
  surface: "#16161f"
  surface-2: "#1f1f2a"
  line: "#2c2c3a"
  text: "#eef0f6"
  text-2: "rgb(255 255 255 / 0.75)"
  text-3: "rgb(255 255 255 / 0.5)"
  muted: "#8d90a3"
  accent: "#7c5cff"
  accent-2: "#a48bff"
  play: "#22c55e"
  warn: "#f5b942"
  danger: "#ef4444"
  danger-text: "#fca5a5"
  error-text: "#fecaca"
  success: "#4ade80"
  scrim: "rgb(10 10 16 / 0.9)"
  focus: "rgb(255 255 255 / 0.85)"
  glass: "rgb(0 0 0 / 0.32)"
  glass-strong: "rgb(10 10 16 / 0.6)"
  glass-hover: "rgb(255 255 255 / 0.09)"
  glass-line: "rgb(255 255 255 / 0.08)"
  glass-on: "rgb(255 255 255 / 0.16)"
  glass-on-line: "rgb(255 255 255 / 0.22)"
  pill: "#ffffff"
  pill-hover: "#e4e6ee"
typography:
  display:
    fontFamily: "'Segoe UI Variable Text', 'Segoe UI', system-ui, sans-serif"
    fontSize: "34px"
    fontWeight: 700
    lineHeight: 1.1
  title:
    fontFamily: "'Segoe UI Variable Text', 'Segoe UI', system-ui, sans-serif"
    fontSize: "26px"
    fontWeight: 700
    lineHeight: 1.15
  headline:
    fontFamily: "'Segoe UI Variable Text', 'Segoe UI', system-ui, sans-serif"
    fontSize: "20px"
    fontWeight: 600
  body:
    fontFamily: "'Segoe UI Variable Text', 'Segoe UI', system-ui, sans-serif"
    fontSize: "14px"
    fontWeight: 400
  label:
    fontFamily: "'Segoe UI Variable Text', 'Segoe UI', system-ui, sans-serif"
    fontSize: "12px"
    fontWeight: 600
    letterSpacing: "0.08em"
rounded:
  button: "8px"
  base: "10px"
  notice: "12px"
  banner: "14px"
  panel: "18px"
  modal: "18px"
  pill: "999px"
spacing:
  sm: "8px"
  md: "16px"
  lg: "24px"
components:
  button-pill:
    backgroundColor: "{colors.pill}"
    textColor: "{colors.bg}"
    rounded: "{rounded.pill}"
    padding: "9px 20px"
  button-pill-hover:
    backgroundColor: "{colors.pill-hover}"
  button-pill-large:
    backgroundColor: "{colors.pill}"
    textColor: "{colors.bg}"
    rounded: "{rounded.pill}"
    height: "44px"
    padding: "0 32px"
  button-pill-small:
    backgroundColor: "{colors.pill}"
    textColor: "{colors.bg}"
    rounded: "{rounded.pill}"
    padding: "6px 14px"
  button-default:
    backgroundColor: "{colors.surface-2}"
    textColor: "{colors.text}"
    rounded: "{rounded.button}"
    padding: "8px 16px"
  button-default-hover:
    backgroundColor: "{colors.line}"
  chip:
    backgroundColor: "{colors.glass}"
    textColor: "{colors.text-2}"
    rounded: "{rounded.base}"
    height: "36px"
    padding: "0 12px"
  chip-selected:
    backgroundColor: "{colors.glass-on}"
    textColor: "{colors.text}"
  segmented:
    backgroundColor: "{colors.glass}"
    textColor: "{colors.text-2}"
    rounded: "{rounded.base}"
    height: "36px"
    padding: "2px"
  segmented-selected:
    backgroundColor: "{colors.glass-on}"
    textColor: "{colors.text}"
    rounded: "{rounded.button}"
  filter-toggle:
    backgroundColor: "{colors.glass}"
    textColor: "{colors.text-2}"
    rounded: "{rounded.pill}"
    height: "30px"
    padding: "0 12px"
  popover:
    backgroundColor: "{colors.surface-2}"
    rounded: "{rounded.notice}"
    padding: "12px"
  game-tab:
    textColor: "{colors.text-2}"
    padding: "10px 14px"
  search-field:
    backgroundColor: "{colors.glass}"
    textColor: "{colors.text}"
    rounded: "{rounded.base}"
    height: "36px"
    padding: "0 12px"
  cover-card:
    backgroundColor: "{colors.surface}"
    rounded: "{rounded.base}"
    width: "180px"
    height: "270px"
  continue-banner:
    backgroundColor: "{colors.glass-strong}"
    rounded: "{rounded.banner}"
    height: "180px"
  notice:
    backgroundColor: "{colors.glass-strong}"
    textColor: "{colors.text}"
    rounded: "{rounded.notice}"
    padding: "8px 8px 8px 16px"
  game-hero:
    backgroundColor: "{colors.surface}"
    rounded: "{rounded.banner}"
    height: "300px"
  fact-tile:
    backgroundColor: "{colors.glass}"
    rounded: "{rounded.notice}"
    padding: "12px 16px"
  info-panel:
    backgroundColor: "{colors.glass}"
    rounded: "{rounded.notice}"
    padding: "16px"
  account-card:
    backgroundColor: "{colors.glass}"
    rounded: "{rounded.notice}"
    padding: "12px 14px"
  settings-panel:
    backgroundColor: "rgb(22 22 32 / 0.82)"
    rounded: "{rounded.panel}"
---

# Design System: Guild

The tokens above are the CSS custom properties in `src/app.css`. Use them; add a token before adding a raw value.

## Overview

**North star: "Afterglow"** (owner, 2026-11-06). The library glows with whatever you played last. Everything else is dark, quiet glass, so the covers and that one glow carry the color. Chrome has no color of its own; color belongs to the games, and white belongs to the one primary action.

The last-played game's art, heavily blurred and saturated, tints the whole window and fades to near-black lower down. On top: translucent dark-glass chrome with thin light borders, covers as the main content, and one solid white pill for the primary action. Dark only, dense, content first. A Windows desktop app, not a web page.

## Colors

- **Base:** `bg`, `surface`, `surface-2` and `line`, a near-black blue-violet. Text is `text`, `text-2` (white 75%), `text-3` (white 50%) and `muted`.
- **Glass:** `glass`, `glass-strong`, `glass-hover`, `glass-line`, `glass-on`, `glass-on-line` fill and border every bar, chip, field, notice and panel. Don't invent a new alpha.
- **White pill** (`pill`, `pill-hover`): the primary action only (Play, Install, Log in). Written as literals in `app.css` (`button.pill`).
- **Accent violet** (`accent`, `accent-2`): toggles that are on, links in Settings, progress bars, the Update chip's arrow and the Proton build that is in use (Settings → Wine). Never the main call to action.
- **Status:**
  - `play` green: a running game only (the Playing badge and the card ring).
  - `warn` amber: a store needs attention.
  - `danger` red: destructive actions and error notices. Use `danger-text` for destructive text on glass, because `danger` is too dark at small sizes.
  - `success` green: Saved, Connected, test results. `error-text`: the text of error lines.
  - `scrim`: the bottom stop of gradients over art.
- Store tiles in Settings use literal brand tints: #1b2838 Steam, #2a2a2a Epic, #86328a GOG, #232f3e Amazon Games, #9147ff IGDB; Game Journal's tile uses its own colours (#fb7a50, its GJ monogram in #2a0d04).

**One bright thing.** The white pill is the only solid-bright element on a screen. Violet and green never compete with it.

## Typography

One family: Segoe UI Variable Text, falling back to Segoe UI and system-ui. Hierarchy comes from weight, size and uppercase tracking.

| Style    | Use                                                                                                                |
| -------- | ------------------------------------------------------------------------------------------------------------------ |
| Display  | 34px/700, the game page title                                                                                      |
| Title    | 26px/700, the Continue banner game name                                                                            |
| Headline | 20px/700 Settings section titles; 16px/700 dialog titles                                                           |
| Body     | 14px; 13px for hints and secondary lines                                                                           |
| Label    | 12px/600 uppercase, 0.08em tracking: section labels, Settings group headings, tile and tab headings. 11px on chips |

No UI text below 11px. Counts and numbers use tabular figures. Folder paths in the install panel use the system monospace (Cascadia Mono on Windows) at 13px.

## Layout

- **Window:** the sidebar on the left, the full window height, and a right pane holding the toolbar, optional notices, then the content area. 24px gutter on bars and notices. Controls on bars are 36px high. Spacing steps are 8, 12, 16 and 24px.
- **Library:** a virtualised grid of fixed 180×270 covers, 16px gap, columns centred. Only rows near the viewport exist in the DOM, so card size and gap are constants. The Continue banner (180px) and section labels scroll with the grid.
- **Grouping** follows the sort; there is no separate group control. Each group starts on a new row under its own label with a `text-3` count. Empty groups are hidden. Favorites come first as their own group. Hidden games are left out everywhere except the Hidden view.

  | Sort             | Groups                                                                    |
  | ---------------- | ------------------------------------------------------------------------- |
  | Recently played  | Today · This week · This month · Earlier · Never played                   |
  | Most played      | 500 h+ · 100-500 h · 50-100 h · 20-50 h · 10-20 h · 0-10 h · Never played |
  | Longest to beat  | 100 h+ · 40-100 h · 15-40 h · 5-15 h · Under 5 h · Unknown                |
  | Shortest to beat | the same, reversed                                                        |
  | Title            | none                                                                      |

- **Toolbar,** left to right: search, store selector, Installed, active filter chips, Filters, then Sort, Update (only when one is ready) and Add a game pushed right. When the pane is too narrow it wraps to a second row (8px apart): search grows from 160px up to 380px, the filter chips wrap, and Sort, Update and Add a game wrap together and stay right-aligned.
- **Sidebar** (`Sidebar.svelte`, Sidebar C): 224px, `glass` fill, `glass-line` right border, a `nav` landmark before the right pane. It stays on the game page, the only way to Downloads and Settings. Top to bottom:
  - Library with its count, then Favorites with its count only while it holds a game. Rows are 32px, 8px radius, a 17px line icon, 13px `text-2`; the chosen row is `glass-on` and `text` with `aria-current="page"`. Counts are 11px `text-3` tabular figures over the whole library (one card, one game; hidden games only in Hidden's own count), so they don't move while you search.
  - A Status Label heading, then Playing, Backlog, Beaten and Dropped in that order, each a plain row with a 17px line icon and its count: Playing a play triangle, Backlog a pile (a box under two shorter lines), Beaten a flag, Dropped a circle with a slash. Backlog always shows (every game without another status); the other three only while they hold a game. Counts leave out hidden games.
  - A Collections Label heading (11px `text-3`) with a 24px round + on its right. + opens a name field at the top of the list: Enter creates, Escape cancels.
  - One 44px row per collection: a stack of up to three covers (20×30, 3px radius, newest in front, each one behind 5px right, 1px up and 15% dimmer; a `glass` tile when it has none), its name and "N games" in 11px `text-3`. The stacks load only after the grid's first covers. Without collections, a 13px `text-2` note in a `glass-line` box says what they are for. Only this list scrolls; the rows above and below stay put. The list keeps 4px of room on every side so the focus ring isn't clipped.
  - A ⋯ button on a collection's hover and focus, and the same menu on right-click and Menu or Shift+F10 (`ActionMenu.svelte`): Rename (the field takes the row; Enter or leaving saves, Escape cancels) and Delete…, which asks in the row with focus on Cancel. Deleting moves focus to the next row, else the previous, else +; deleting the chosen collection returns to Library. Create, rename and delete failures show as a red note under the list.
  - Hidden with its count, only while it holds a game.
  - Pushed to the bottom: Downloads only while something downloads, with its job count and a 3px `accent-2` bar under the label, updated per poll; it opens the Downloads popover to its right. When the last download ends with focus on it or in its popover, focus moves to Settings. Then Settings, which opens the dialog and carries the 8px amber dot only for a real problem: a saved login that stopped working, or a store that was set up and broke. A store never set up raises nothing.
  - Library through Hidden, status rows and collections included, are one Tab stop on the chosen row (`tabindex` 0 there, -1 on the rest); Up, Down, Home and End move between them. +, Downloads and Settings are their own Tab stops; ⋯ is not, its menu opens from the row with Menu or Shift+F10. Every row's accessible name is its name and count ("Favorites, 14"; "Co-op, 6 games"). When the chosen row goes away (its last favorite or hidden game, or a deleted collection), the view returns to Library and focus that was in the sidebar goes to Library.
  - Below 1100px wide (`RAIL_BELOW` in `sidebar.ts`, also used by the grid's first-covers estimate) it is a 64px rail, switched instantly with no width transition because the virtualised grid's columns follow its width: 44px icon-only buttons with 20px icons, collections as their cover stack only (23×34 covers), a 28px `glass-line` rule in place of the Status heading and another in place of the Collections heading, + as the 24px round button under the collections, and no ⋯ (right click and Menu or Shift+F10 still open the menu). Each button has a `Tip` with its name and count, on hover and keyboard focus, opening to the right, 16px out, so it never covers the next icon. Menu or Shift+F10 opens a collection's menu beside its icon. Downloads shows its progress as an `accent-2` ring inside the button's edge instead of the bar; the Settings dot sits in the button's top right. The collections list scrolls without a visible scrollbar. While a name field, a delete question or a failure note is open, the full 224px sidebar lies over the content on `surface-2` with `shadow-modal`, so the grid keeps its width; it returns to the rail when that closes (a failure note closes on Escape, when focus leaves the sidebar or when a row is chosen, in either width).
- **Views:** a sidebar row picks a view (Library, Favorites, a status, a collection, Hidden), never a filter: no chip, not "Results". The toolbar's search, filters and sort narrow and order it, and clearing them keeps the view. The label above an ungrouped grid names the view with its count, or Results while search or filters are on. The Continue banner shows only in Library. A status view leaves out hidden games and puts favorites first. An empty view with no search or filters on says so in its own words without a Clear button ("No favorites yet…", Library with every game hidden too, Backlog with every game given another status); a library with no games at all keeps the empty-library state. Choosing a row on the game page closes the page with focus on the row.
- **Settings:** a modal panel, max 760px wide, with a 190px section list on the left (stacked under 640px) that works as vertical tabs: only the chosen section shows, from its top. Sections: Accounts (Stores, then Game data with IGDB and SteamGridDB, then Game Journal), General, About. Each section is a title, then Label headings over one rounded `glass` group per heading, its rows split by `glass-line` rules. Never a box per row. About opens with the 64px app logo beside Guild and its version, the acronym in small italic `text-3`, one line on what Guild is for, and Source code · GPL-3.0 · Credits (the README's Thanks); its Updates row then says only what the last check found. On Linux a Wine section sits between General and About (Windows never shows it), direction A (2026-11-09):
  - The top group: an umu-launcher row with Install only while umu is missing, then Proton for Windows games, one menu (Newest, naming the build that is now, then each build) with the subtitle that a game's own choice in Launch options comes first.
  - Game tools: Gamescope, MangoHud and GameMode, one switch row each (name, one line on what it does), off by default, and a note that a game's own choice in Launch options comes first. A tool that isn't installed shows its switch disabled and "Not installed" in the row, or in the Flatpak the Flathub extension to install.
  - Proton builds: one row per build, by a readable name where the folder name allows ("Proton-CachyOS 11.0 (v3)", `protonName` in `format.ts`), with an accent "in use" tag on the build games run with, a "Steam" tag on Steam's, its size once measured, and Remove with an inline confirm for Guild's own only. The last row, Install another build, folds out one panel with a GE-Proton / Proton-CachyOS segmented control and that source's releases, each with Install (its percent while it runs) or Installed.
  - Prefixes: the heading carries the count and total size on the right. One row per game prefix with its name (the copy key and "Game no longer in your library" once the game is gone), its size once measured, and a ⋯ menu with Open folder, winecfg, winetricks (disabled when neither the system nor any Proton build has it; a note under the group says why) and Remove…, which asks in the row that saves in it are lost unless cloud saves are on, with focus on Cancel.
  - Rows in these two lists are one height, with or without a button.
- **Settings → Game Journal** (Accounts, after Game data, under its own Game Journal heading): one row like the store rows, Game Journal's own monogram tile (GJ, #2a0d04 on #fb7a50, as its web app shows it), "Game Journal", then the state small under it, worded like the stores: Log in, Log out, "Not logged in".
  - Logged out: "Not logged in", Options (the Server field, the production address as its placeholder, Reset once another is typed; `http://localhost` only in debug builds) and Log in. The address is checked and saved when Log in starts, and Enter in the field starts it too; a bad address starts nothing and says why under the group, keeping what was typed. After the server ended the session, the subtitle says "Logged out of Game Journal." in `warn` with a Dismiss button; that and the Settings dot last across restarts until a log-in or Dismiss. A keyring that can't be read shows its error there in `warn` instead.
  - Log in opens the server's `/device` page in the browser with the code filled in and folds out one panel under the row, focus on its Cancel: "Getting a code…", then "Approve this code at journal.biem.cloud/device" (the address a link that opens the same page again) over the code in the app's mono stack (`ui-monospace, 'Cascadia Mono'`) at 20px semibold, so it compares letter by letter with the page. Like GitHub's and VS Code's device sign-in, the code is for checking, not typing. Cancel, leaving Accounts, closing Settings, hiding the window and quitting stop the log-in at once, and Cancel folds the panel at once. Otherwise the panel stays until the outcome is on screen (the profile fills in after); then, if focus was still in the row, it goes to Log out after a log-in, else to Log in.
  - Logged in: the 16px round avatar, display name and @username small under the name (and the server when it isn't the default, then "Synced 5 min ago" once a play status sync completed with nothing left for later; it keeps counting and picks up a sync that completes while Settings is open), and Log out. The status sync itself is silent: no spinner, and a failed sync shows nothing (only a lost session raises the dot). Log out forgets the log-in on this PC at once and tells the server in the background. Failures show as a note under the group.
- **Game page:** covers the right pane's content area, beside the sidebar, while the library stays mounted underneath, so its scroll position survives. A column up to 1360px: the 300px hero, a tab row (Overview, Journal, DLC, Saves, Launch options, Installation); on Linux, Launch options adds a Proton menu chip (Default follows Settings), also for added games, and never for a native Linux GOG build; then Gamescope, MangoHud and GameMode rows, each a Default / On / Off menu chip (Default follows Settings), for every game including native ones; a tool that isn't installed shows a disabled Off chip and "Not installed". A Windows game's first launch on Linux shows Setting up… in the busy pill, the card badge and Continue until its program runs, with the percent while its Play downloads umu-launcher or GE-Proton first. Once a Windows game has run on Linux, Installation gets a Wine prefix row with Open, winecfg and winetricks (disabled with the same reason as in Settings); never for a native Linux build, and never Remove, which stays in Settings and the uninstall confirm. Its uninstall confirm offers an Also remove its Wine prefix checkbox, off by default, then three fact tiles and an About / Details grid (1.7fr / 1fr).

## Elevation and shapes

- Depth over the tint comes from glass fills and a 1px light border, not shadows. Bars have no shadow.
- Shadows are black and directional:
  - cover at rest: `0 4px 12px rgb(0 0 0 / 0.45)`
  - cover hover: `0 16px 34px rgb(0 0 0 / 0.6)`, a 2px white ring, a 4px rise and 1.03 scale
  - banner: `0 10px 30px rgb(0 0 0 / 0.45)`
  - dialogs and popovers: `--shadow-modal`
- The only colored ring is the green one on a running game.
- Radii: 8px plain buttons and menu rows, 10px covers, chips, fields and rows, 12px popovers, notices, tiles and groups, 14px banner and hero, 18px dialogs, full pills for primary actions, toggles and small round buttons.
- Borders are always 1px and translucent.

## Components

- **Buttons:**
  - Primary is the white pill, 700 weight (large 44px on the game page).
  - Default is `surface-2`, stepping to `line` on hover.
  - Glass is `glass-on` with `glass-on-line`, for secondary actions on glass.
  - Destructive actions use `danger-text`, never a red fill.
  - Focus is a 2px `focus` outline with 2px offset, everywhere. Disabled is 60% opacity. A busy button ("Downloading…", "Queued") is `aria-disabled` so it keeps focus. Play on a card or the Continue banner turns into a busy Launching… pill until the launch command returns, so a second click starts nothing.
  - Favorites and Settings switches change on click and flip back if the save fails; Settings opens on the last read view and refreshes behind it.
- **Chips:** 36px, `glass` fill, `glass-line` border, `text-2`. Selected (`aria-pressed`) is `glass-on`, `glass-on-line`, `text`.
  - The store selector is one segmented control (a bits-ui `RadioGroup`) listing only the stores the library has games from. It is absent with one store. Arrows (all four), Home and End move to a segment and pick it, wrapping; one segment is the Tab stop.
- **Tooltips** (`Tip.svelte`, bits-ui): `surface-2`, `glass-on-line` border, 8px radius, 12px `text`, shadow `0 8px 24px rgb(0 0 0 / .5)` (`--shadow-modal` is for dialogs). One provider in `App.svelte`: hover opens after 500ms, and a neighbour within 300ms opens at once. Keyboard focus opens at once; focus that moves without the keyboard (a dialog handing focus back, a popover focusing its first button) opens none. Fades in 120ms, not under reduced motion.
  - Use on icon-only buttons (keep the `aria-label`) and on labelled buttons whose hint explains something else. A button that can be disabled gets a `tip-anchor` wrapper (`inline-flex`), since a disabled button fires no pointer events; the wrapper also opens on focus of the button inside. Text that shows less than the tooltip (a file name for its path) gets a plain `Tip`.
  - Ellipsized text whose tooltip repeats it in full (paths, `.note` lines) uses `truncated`: hover only, no tab stop, and it opens only while the text is actually cut. The game card keeps its native `title`.
- **Popovers** (Filters, Sort, Downloads, Notes, the ⋯ menu, Play with): `surface-2`, `glass-on-line` border, 12px radius, modal shadow.
  - Filters, Downloads, Update and Notes are bits-ui `Popover`s: focus moves in on open, Tab stays inside, Escape closes only the top one and returns focus to its button, a click outside closes, and mouse Back and Forward leave them open (`keepOnBackForward`). They follow their button, flip and shift to stay inside the window, and don't lock page scroll. The Filters popover has Install, Your playtime, How long to beat and Has (with more than one store); lists are sidebar views.
  - Sort, Language (Settings and the install panel), Proton, the install folder menu and Play with are bits-ui `DropdownMenu`s (`ChoiceMenu.svelte`, `PlayButton.svelte`): the caller's chip is the trigger, focus starts on the chosen item, arrows, Home, End and typing a letter move between items, Escape or a pick returns focus to the chip. Mouse Back and Forward leave them open (`keepOnBackForward`).
  - A Settings prefix row's ⋯ menu and a sidebar collection's ⋯ menu (`ActionMenu.svelte`) are bits-ui `DropdownMenu`s too; the collection's right-click and Menu key open one instance at the pointer: focus starts on the first item that can run, a disabled item stays listed, and a pick returns focus to ⋯ (Remove… and Delete… move it to the row's Cancel, Rename to its field).
  - The game menu (`GameMenu.svelte`) is a bits-ui `DropdownMenu` too: on the game page the ⋯ button is its trigger; a card's right-click opens the one instance in `App.svelte` at the pointer, and a grid scroll closes it. Focus starts on the first item. Favorite, then Status, a submenu of the four statuses as radio items (`menuitemradio`) with a check on the chosen one (picking it again changes nothing), then Score, the same kind of submenu (5 stars down to 0.5 stars, then No score), then Add to collection. Right opens a submenu, Left or Escape closes only the submenu. Menu and submenu flip and shift to stay 8px inside the window. Keys typed into the new collection's name stay in the field, and while it is open hovering does not move focus; Escape there cancels only the name.
  - The import pickers in Settings (Epic, Amazon) are a bits-ui `Combobox` (`GamePicker.svelte`): the Settings field look, the menu look for the list, opening with the first game picked. Typing filters by part of the title and clears the pick, so Import stays disabled until a game is chosen; a query matching nothing shows one row, "No game with that name". Emptying the field brings back the full list with the first game picked. Arrows and Enter pick, Escape closes only the list, and the list sits above the Settings dialog (z-index 50). Mouse Back and Forward leave it open (`keepOnBackForward`).
  - Bits-ui menus keep Tab inside the menu (WAI-ARIA menu pattern), and open a submenu on hover as well as Right. None lock page scroll (`preventScroll={false}`): bits-ui's lock also turns off pointer events on the page, which swallowed the first click outside, so moving from one open menu to another chip took two clicks.
  - Chosen rows carry the same check mark (`Check.svelte`).
  - Ctrl+K does nothing while the install popup, a game menu, Play with or the update notes are open, since they hold focus; Escape first, then Ctrl+K.
  - Menus use `menuitemradio` or `menuitemcheckbox`.
  - Destructive confirms ask inline in the menu or row, and focus goes to Cancel.
- **Dialogs** (Settings, Add a game, Steam log in): bits-ui `Dialog`s over a dimmed scrim, `surface-2` (Settings frosted), `glass-on-line` border, 18px radius, modal shadow.
  - Focus moves in on open: Settings to its close button, Add a game to the program field, Steam log in to the account field. Tab stays inside. The dialog is `aria-modal` and the app behind it is `inert`, so screen readers and focus skip it.
  - Escape or a click outside closes only the top layer (a menu, popover or tooltip opened inside, or Steam log in over Settings) and returns focus to what opened it. Mouse Back and Forward never close a dialog (`keepOnBackForward`), and App ignores them while one is open.
  - Stacking: Settings and Add a game 20, the install popup and Notes 30, Steam log in 40, menus and the other popovers 50, tooltips 60.
- **Cover card:**
  - States: installed is full color. Not installed is `saturate(0.5) brightness(0.75)`, with no chip at rest; its cover button's label says it isn't installed. Running gets the green badge and ring. Installing gets a 6px progress strip. Queued and Paused get glass chips.
  - In the playtime and length sorts, a stat chip ("38 h played", "~25 h to beat") sits bottom-left. An installed game with an update gets an Update chip there.
  - Loading: while the cover loads the card shows `surface-2`, then the cover's average color, then the image fading in over 150ms.
  - Which cover: signed in to Game Journal, a cover chosen there wins over the store cover, and a backdrop chosen there wins over the store hero on the game page and the library backdrop; each is applied after the next sync and falls back to the store art once removed. Otherwise the card's first copy's (its Steam copy when it has one). Steam: the library portrait (600×900). GOG and Amazon: GOG GamesDB's portrait cover for that id. Epic: `DieselGameBoxTall`. An added game: its own file, else SteamGridDB. Without a cover, that copy's landscape header; without either, the title card. Game Journal follows the same rule (`docs/architecture.md`, Covers, in `TheBiemGamer/gamejournal`), so a game looks the same in both apps; change both together.
  - The store logos sit top-right, one 26px glass circle per store, at 77% scale and 60% opacity at rest and full size and opacity on hover and focus.
  - On hover and focus: lift, white ring, title, and a small pill: the white Play pill when installed, a glass Install pill when not. The hover overlay is absent when idle, not transparent, to keep scrolling cheap.
- **Notices:** `glass-strong`, 12px radius, with a dismiss button. Errors get a red border and `error-text` and are `role="alert"`; the others are `role="status"`.
- **Fields:** 36px, `glass` fill, `glass-line` border, `text-3` placeholder. Saved secrets show only as a read-only "••••••••" field with "Saved", Replace and Remove; the real value never reaches the UI.
- **Toggle:** 40×22 pill, white 18% off, `accent` on, a bits-ui `Switch`; Space and Enter flip it.
- **Game page:**
  - The window tint switches to this game's art while the page is open.
  - The hero has a gradient top (`glass`) and bottom (`scrim`), the title and a meta line bottom-left, and actions bottom-right: the score, a round ⋯ button and the large white pill.
  - Score (`ScoreStars.svelte`): a 44px glass chip (`glass-on`, `glass-on-line`, as tall as ⋯) holding five 20px stars, filled in `text` and empty in white 40%, so Play stays the one bright element. A click on a star's left half gives half a star, its right half the whole star; clicking the score shown clears it; the pointer previews what a click would pick. It is one `role="slider"` Tab stop named "Score", 0–5 with its value said as "Score 4.5 of 5" or "No score": Left/Down and Right/Up move half a star (below half a star is no score), Home clears, End is 5 stars. Stored as half stars 1–10 per copy key, like the status.
  - A game owned in more than one store gets a split pill: the left half picks the store, the right half plays or installs. The choice isn't stored.
  - Fact tiles (Playtime, Last played, How long to beat) are all exactly two lines tall, so a late answer never changes the row height. A tile with nothing to say is absent.
  - How long to beat carries a small "IGDB" credit link; the attribution is required.
  - Tabs with nothing for the game are hidden, but the tab row always shows. Journal is the exception: it always shows, since it is where writing starts. They are bits-ui `Tabs`: Left, Right, Home and End move focus and open the tab, wrapping; the open tab is the Tab stop and the panel is not. Inactive tabs carry no `aria-controls` (bits-ui links only the open panel).
- **Journal tab** (`Journal.svelte`): right after Overview, its count the number of entries (none at 0, like DLC's). Overview's 1.7fr / 1fr grid: a Journal panel left, a Review panel right, each a `glass` panel under a Label heading. Its data loads with the page; skeleton lines hold both panels until it arrives. Everything stays on the PC, written without a Game Journal log-in, and works for added games too.
  - Journal: the heading, the composer, then the entries, newest played first, split by `glass-line` rules. The composer is always open: one framed `glass` box (10px radius) holding a borderless textarea ("What happened this session?") and a bar under it with the meta line on the left ("Today", then the time played Guild will fill in) and, on the right, the Spoilers and Private toggle chips and Save. A new entry is dated today; its time played is the last session Guild timed for the card when that ended within 12 hours (Steam launches aren't timed, so they get none). Each entry: a 13px `text-3` tabular meta line (day played · time played · mood; an unknown part is left out, never a dash) with a 24px round ⋯ (Edit, Delete…), an optional 600 title, then the text in `text-2`, line-height 1.55, line breaks kept. Title and mood come only from older entries and Game Journal; Guild no longer asks for them. Major spoilers hide the text behind "Major spoilers" and a Show chip; minor ones show a small "Minor spoilers" line over the text. Without entries: "Nothing written yet." Delete… asks in the entry with focus on Cancel.
  - Review: an optional 600 title (older reviews), the text, then small tags (Draft or Published, Contains spoilers); ⋯ beside the heading (Edit, Delete…). A review's own rating is never shown or sent: the game's score is the score. Without one: "No review yet." and a Write a review chip. Reviews on the card's other store copies follow under "Other reviews", read-only, without ⋯.
  - Sync conflict (Game Journal changed an item this PC changed too): the item stays in its place without ⋯ and shows "Changed on this PC and on Game Journal" in `warn`, then two `glass` boxes side by side (stacked when narrow), This PC and Game Journal, each with a 12px `text-3` head ("Edited 28 Nov 2026, 14:05" or "Deleted …", and a small Newer pill on the newer one), then one 12px `text-2` line with the other synced fields that differ (played date, time, mood, spoilers, Draft or Published, visibility), then its title and text, or "Deleted" in italic `text-3`. Under them Keep this PC and Keep Game Journal chips; after either, focus goes to the composer or the review's ⋯ (Write a review when none is left). No dialog and no banner. A write waiting to upload shows nothing. A save or delete of an item that a sync changed while it was open is refused with a red note under the panel; the tab shows the new version, the editor keeps the text, and the next Save goes over the new version. When the item is gone, its open editor stays as a new one, so Save writes it again. The tab reads again when Settings closes, since the Game Journal account may have changed, and after a sync changed its entries or review.
  - Every form is the composer's box: the text, then toggle chips and buttons. An edit opens in the entry's place from ⋯ Edit, the review in its panel. Entry toggles: Spoilers (off is none, on is major) and Private (on by default; off is public). Review toggles: Contains spoilers and Published (off is a draft); publishing makes the review public, a draft private. An edit changes only what the form shows: title, mood, day and time played stay, and minor spoilers or an unlisted entry stay so until the owner flips that toggle. Toggle chips are 28px round buttons with `aria-pressed`: off is an outline in `text-2`, on is `glass-on` with a check. Save is a glass button, never the white pill; an edit adds Cancel before it. Ctrl+Enter saves. Escape, like Cancel, closes an edit at once when nothing changed, else asks "Discard changes?" in the bar with focus on Keep editing; in the composer it asks only when something was written, and Discard empties it. A failed save shows a red note under the panel and keeps the text; the composer and open editors survive switching tabs, since the tab stays mounted (hidden) for the whole game page. After a new entry the composer empties and keeps focus; closing an edit returns focus to the item's ⋯, the review's to its ⋯ or Write a review.
- **Install panel** (Epic, GOG, Amazon; Steam uses its own dialog): one component, `InstallPanel.svelte`, with the same fields in the same order everywhere. In the library it floats beside the cover (380px, `surface-2`, 18px radius, modal shadow; a scroll elsewhere or a click outside closes it). On the game page it opens over the page under the Install pill, right edges aligned, without a title; nothing below moves. A click outside or Escape closes it either way.
  - A sizes line ("1.8 GB download · 3.4 GB on disk"), each part only when the store tool reports it. The sizes are cached, so a second open is complete at once.
  - Folder: the real path in monospace, a 6px bar of the drive's use with the game added (`accent`, `warn` when it doesn't fit) and "N free after install". The path is always the real target: with no install folder set, Epic's is Legendary's own (`install_dir` in its `config.ini`, else `~/Games`) plus the game's `FolderName`; GOG and Amazon use `~/Games`. Change opens a menu: the store's install folder, folders used before for it, a `Games` folder on each other drive, then Another folder…. The folder installed to becomes the store's install folder.
  - Not enough room: Install is disabled and the line reads "Needs X, Y free" in `warn`. Rust checks again before queueing.
  - DLC: a checkbox row per DLC with its size for up to 4; from 5 one All DLC (N) row that folds out the list. All start ticked.
  - Language (GOG with more than one) is a menu row; Build (GOG on Linux with a native build) is a segmented Linux / Windows control, a bits-ui `RadioGroup` like the store segments.
- **Link chips:** 28px pills with a 14px logo, `glass-hover` fill. The UI sends a link kind and Rust builds the URL.
- **Text:**
  - Every UI string goes through `t()` from `src/lib/i18n/<lang>.json`.
  - Backend messages arrive as codes, worded under `msg.<code>`.
  - Store, tool and game names are never translated.
  - Release notes in `CHANGELOG.md` stay English.

## Do

- Format numbers into labels in `src/lib/format.ts`. Rust sends numbers, ids and timestamps.
- Reserve space for late data (covers, store details, how long to beat) so nothing jumps.
- Hide an unknown fact instead of showing a dash. A known zero, like Steam's "Never played", is a fact and shows.
- Use the bundled Simple Icons store logos, white. Never fetch them at runtime.
- Respect `prefers-reduced-motion` (global in `app.css`).

## Don't

- Gradient text, colored glow halos, or neon for its own sake.
- Status text or spinners on every start. Store refreshes are silent.
- A light theme.
- A live blur or `backdrop-filter` on anything that scrolls. Blur once into a canvas (`Ambient.svelte`) or only on small surfaces that don't scroll.
- A second solid-bright button next to the white pill.
- New UI libraries or packages without the owner's approval.

## Owner decisions

- The look: last-played art blurred and saturated behind everything, dark glass chrome, white pill for the primary action (2026-11-05).
- Covers carry the real store logo top-right. Not installed means faded, with no chip at rest; Install shows on hover (2026-11-26).
- The game page's fact tiles are Playtime, Last played and How long to beat, not size. Size lives in Details.
- Settings is a frosted panel with Accounts, General and About, as grouped rows (settings v4, 2026-11-07). Its section list switches sections instead of scrolling to them, and Services moved into Accounts as Game data (2026-11-09). Don't show tool versions there, except when an update is available.
- Ambient color can be turned off, which gives a neutral dark gradient.
- Add a game is a chip in the toolbar. Covers come from SteamGridDB or a file (2026-11-07).
- About header A: logo, name, version and acronym, no Made by and no credit list in the app; Credits links to the README (2026-11-09).
- Sidebar C: Library, Favorites, Collections with cover stacks and Hidden on the left, Downloads and Settings at its bottom; no Home or list view (2026-11-26).
- Play status: a Status section in the sidebar between Favorites and Collections (Playing, Backlog, Beaten, Dropped; Backlog always, the others while they hold a game, icons in both widths) and a Status submenu in the game menu; launching a Backlog game moves it to Playing (2026-11-26).
- Journal tab: journal and review side by side in Overview's grid, editors in place (2026-12-01). Simplified the same day: the composer always open with only text, Spoilers and Private; the date and time played automatic; the review without its own rating; one score per game as stars in the hero (approved mockup `simplify-mock.html`, Letterboxd and Goodreads as references).
- Downloads popover layout F2: one two-line row per download where the row itself is the progress bar (2026-11-07).
- Install panel direction A: beside the cover in the library, inline under Install on the game page, real folder and drive space, DLC chosen there (2026-11-09).
- Settings → Wine direction A: Proton for Windows games as one menu on top, builds listed with their source, one Install another build panel, prefix actions behind ⋯ (2026-11-09).
- Installation tab layout C: rows named after what they're about, words only, no icons (2026-11-08).
- Non-goals: a light theme, achievements, friends, chat, store browsing, macOS.

## Anti-goals

These make the design a failure even when everything works:

- Scrolling less smooth than now. `scripts/bench.ps1` must hold at 4,000 and 15,000 px/s.
- Status text or spinners flashing on every start.
- Layout jumps when data arrives late.
- Generic AI-made decoration: gradient text, glow halos, neon.
