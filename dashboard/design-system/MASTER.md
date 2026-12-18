# Forkbase dashboard design system (v3, "Ember")

Source of truth for every dashboard screen. Tokens live in `app/tokens.css`; shared styles in `app/globals.css`; the
console kit (page head, health facts, KPI strip, sparklines, cards, bars) in `components/console.tsx`. The project
overview (`app/page.tsx`) is the reference screen.

Started with UI UX Pro Max (SaaS admin / developer tool, dense), then fitted to a reference the owner chose: a
near-black console of soft lit cards with one ember-orange accent and violet, green and yellow for data and status.
Replaces v2 "Slate" (navy, green accent) and v1 "Ledger" (green-black, 12px text, icon-only rail).

## Principles

1. **An operator's console.** Every main page opens with what is true right now: a head strip of live facts, then
   measures, then the work. Nothing on screen is made up: every number, dot and pill is bound to server data.
2. **Dense but readable.** Body 13.5px, tables 13-13.5px, nothing under 11.5px. Controls 36px, rows 46px.
3. **Sans for words, mono for code.** Inter everywhere; JetBrains Mono for SQL, ids, keys, paths, versions.
4. **One accent.** Ember orange is the action and the brand. Violet, green, yellow, red are for data and status only.
5. **Cards, not lines.** Hierarchy from lit cards on a near-black ground; 1px borders inside cards.
6. **Dark by default, light as good.** Same hues in light, darkened until text reads at 4.5:1.

## Colour (dark / light)

| Token | Dark | Light | Use |
|---|---|---|---|
| `--bg` | `#090909` | `#efefed` | app ground |
| `--bg-surface-100` / `--card` | `#161616` + top-lit gradient | `#ffffff` | cards, sidebar |
| `--bg-surface-200` | `#202020` | `#f4f4f2` | raised: headers, wells |
| `--bg-surface-300` | `#2a2a2a` | `#e9e9e6` | tracks, empty bars |
| `--fg` / `-light` / `-lighter` / `-muted` | `#f5f5f4` / `#cfcfcd` / `#9a9a98` / `#6a6a68` | `#141413` / `#3a3a38` / `#5f5f5c` / `#9a9a96` | text steps |
| `--brand-fill` | `#fe4a23` | `#fe4a23` | primary buttons, active marks (ink `#1a0500`, 5.8:1) |
| `--brand` | `#ff6b48` | `#c2360f` | accent text |
| `--violet` | `#9780fe` | `#7b61f5` | main data series |
| `--success` | `#2cd88a` | `#0f7a4b` | merged, healthy |
| `--warning` | `#fee142` | `#866b00` | held, waiting |
| `--destructive` | `#ff6b81` (fill `#e11d48`) | `#c0213f` | errors, delete |
| `--info` | `#a594ff` | `#5b3fe0` | running, info |

Each status colour has `-soft` and `-border` variants. Components use tokens, never raw hex.

## Type

| Token | Size | Use |
|---|---|---|
| `--text-2xs` | 11.5 | table head caps, chart ticks (minimum) |
| `--text-xs` | 12.5 | meta, helper text |
| `--text-sm` | 13 | tables, lists, secondary |
| `--text-base` | 13.5 | body, controls |
| `--text-lg` | 16 | card titles |
| `--text-xl` | 18 | sheet titles |
| `--text-title` | 28 | page titles |
| `--text-stat` | 39 | large stats; KPI strip values are 28 |

## Space and size

Spacing 4, 7, 10.5, 15, 18, 21, 28, 36, 43, 57. Radius 5 / 7 / 10.5 / 12.5 (cards) / full: corners stay modest.
Controls 36 (sm 30, lg 44), rows 46, table head 40, topbar 56, sidebar 210 (68 folded), sub-menu 220, sheet 680,
gap 18, page padding 28. Breakpoints 1100 (sidebar folds, grids stack), 900, 720.

## Console kit (`components/console.tsx`)

- **ConsoleHead**: 28px title; under it a strip of `Health` (dot bound to up/down/off) and `Fact` chips; actions right.
- **Kpis / Kpi**: one card split into cells (label, 28px value, one line of context, optional `Spark`). A cell may link.
- **Spark**: 28px area chart of a real series; flat hairline when there is no data.
- **Card**: 52px header (title, count, actions), body padded or flush for tables and lists.
- **SegBar**: parts of a whole as one 12px bar plus a legend table (count, share, extra).
- **BarList**: label, proportional bar, number; rows link to the filtered list.
- **KeyList**: key, mono value, action (copy).
- Layout grids: `ov-grid` (2fr / 1fr) and `ov-grid3`.

## Behaviour

- **Tooltips everywhere**: one layer shows `title`, an icon-only control's `aria-label` and text cut off by an
  ellipsis, on hover (350ms) or keyboard focus. Never rely on the native `title` popup.
- Motion: 120 / 180 / 280ms, ease-out `cubic-bezier(.22,1,.36,1)`; numbers slide (Animate UI); reduced motion respected.
- Focus ring on every interactive element.

## Anti-patterns (do not)

- Made-up numbers, deltas, statuses, or dots and badges not bound to real state.
- Eyebrow labels, decorative icon tiles, arrows on links, captions that explain the obvious, em dashes in copy.
- Raw hex in components; text under 11.5px; grey-on-grey below 4.5:1; large radii.

## Forkbase Cloud's console

The console (`crates/forkbase/src/saas/console/`) is rendered by the server with the same tokens and shared parts; its own
styles are `assets/saas/cloud.css`.

- **One header and three tabs** (Projects, Usage, Organization). A sidebar belongs inside a project, and to the admin.
- **The fork line** is the one signature: main as a line, a change on its own line beside it, and a dashed way back
  until a person approves. It stands beside sign-in and is the project's Get started page. Draw it only where a real fork
  is being shown.
- **No set-up theatre.** No steppers, tours, checklists or progress rings. A first screen asks for the one thing it
  needs and shows what it will make, read from the same files that make it.
- **Settings are rows**: what it is on the left, the control on the right, a line between. Not a grid of cards.
- **A state is a dot and one word.** Pills are for outcomes in tables.
