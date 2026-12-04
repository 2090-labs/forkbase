# Forkbase dashboard design system (v2, "Slate")

Source of truth for every dashboard screen. Tokens live in `app/tokens.css`; a live sheet of them is
`design-system/preview.html`. Generated with UI UX Pro Max (`--design-system "SaaS admin dashboard developer platform"`,
variance 4, motion 4, density 7; color domain "Developer Tool / IDE"; typography "Modern Dark Cinema (Inter System)"),
then fitted to this product: a console people work in all day.

Replaces the v1 "Ledger" look (green-black ground, 12-13px text, 30px controls, caps mono labels, icon-only rail).

## Principles

1. **Readable first.** Base text 15px, tables 14px, nothing under 12px. Controls 36px, rows 44px, click targets >= 36px.
2. **Sans for words, mono for code.** Inter everywhere; JetBrains Mono only for SQL, ids, keys, JSON, logs.
   No all-caps mono labels: labels are sentence case, 13px, medium weight.
3. **One accent.** Green means "the action" and "merged / healthy". Status colours (amber, red, sky) only for status.
4. **Layers, not lines.** Hierarchy comes from surface steps (bg, surface, raised) first, 1px borders second.
5. **Named navigation.** One sidebar with icons and words, grouped; a page's sub-sections are tabs at the top of the page.
6. **Dark by default, light as good.** Every pair meets WCAG AA (4.5:1 text, 3:1 UI) in both.

## Colour

| Token | Dark | Light | Use |
|---|---|---|---|
| `--bg` | `#0B1120` | `#F8FAFC` | app ground |
| `--bg-surface-100` | `#111A2E` | `#FFFFFF` | cards, sidebar, table body |
| `--bg-surface-200` | `#18223A` | `#F1F5F9` | raised: table header, hover rows, wells |
| `--bg-overlay` | `#151F35` | `#FFFFFF` | menus, sheets, dialogs |
| `--bg-field` | `#0E1628` | `#FFFFFF` | inputs |
| `--bg-hover` | `rgba(148,163,184,.10)` | `rgba(15,23,42,.05)` | hover |
| `--border` | `#24304A` | `#E2E8F0` | dividers, card edges |
| `--border-strong` | `#334155` | `#CBD5E1` | inputs, focusable edges |
| `--fg` | `#F8FAFC` | `#0F172A` | primary text (17:1 / 17:1) |
| `--fg-light` | `#CBD5E1` | `#334155` | secondary text |
| `--fg-lighter` | `#94A3B8` | `#475569` | meta, captions (7:1 / 7.5:1) |
| `--fg-muted` | `#64748B` | `#94A3B8` | disabled, placeholders only |
| `--brand` | `#22C55E` | `#15803D` | accent text, icons, focus |
| `--brand-fill` | `#22C55E` | `#15803D` | primary button fill |
| `--brand-ink` | `#052E16` | `#FFFFFF` | text on the fill |
| `--warning` | `#F59E0B` | `#B45309` | held, pending |
| `--destructive` | `#F87171` | `#B91C1C` | errors, delete |
| `--info` | `#38BDF8` | `#0369A1` | info, running |

Each status colour has `-soft` (12% tint background) and `-border` (35%) variants.

## Type

Inter (self-hosted, variable), tabular numbers in tables and stats (`font-variant-numeric: tabular-nums`).

| Token | Size / line | Weight | Use |
|---|---|---|---|
| `--text-2xs` | 12 / 16 | 500 | badges, chart ticks (minimum size) |
| `--text-xs` | 13 / 18 | 400-500 | labels, meta, helper text |
| `--text-sm` | 14 / 20 | 400 | tables, menus, secondary body |
| `--text-base` | 15 / 24 | 400 | body, controls |
| `--text-lg` | 17 / 26 | 600 | card and section titles |
| `--text-xl` | 20 / 28 | 600 | sheet / dialog titles |
| `--text-title` | 28 / 36 | 650, -0.02em | page titles |
| `--text-stat` | 32 / 40 | 600, tabular | KPI numbers |

Mono (JetBrains Mono) at 13-14px for code and ids.

## Space and size

4px base: 4, 8, 12, 16, 20, 24, 32, 40, 48, 64.

| Token | Value |
|---|---|
| `--control` (buttons, inputs, selects) | 36px (sm 32, lg 44) |
| `--row` (table rows, list rows) | 44px |
| `--topbar` | 56px |
| `--sidebar` | 256px (collapsed 68px) |
| `--sheet` | 760px |
| page padding | 32px (20px under 1024px) |
| content max width (non-table pages) | 1280px |

## Shape, depth, motion

- Radius: 6 (badges, small), 8 (controls), 12 (cards), 16 (sheets, dialogs), full (pills, avatars).
- Shadow: cards none in dark (surface step does it), `0 1px 2px rgba(15,23,42,.06)` in light; overlays `--shadow-pop`.
- Motion: 120ms hover/press, 180ms menus/tabs, 260ms sheets; ease-out `cubic-bezier(.22,1,.36,1)`; exits ~70% of
  enters; no bounce on data. `prefers-reduced-motion` turns movement into fades.
- Focus: 2px `--brand` ring with 2px offset on every interactive element, never removed.

## Components (rules)

- **Button**: 36px, 8px radius, 15px medium, 14px horizontal padding, 18px icon. Primary = brand fill; default = surface
  with border; ghost = no border; danger = red. One primary per view.
- **Input / Select**: 36px, `--bg-field`, `--border-strong`, label above (13px medium), helper/error below.
- **Card**: surface-100, 1px border, 12px radius, 24px padding, title 17px semibold, optional description 14px.
- **Stat**: label 13px `--fg-lighter`, value 32px tabular, delta 13px coloured with an arrow icon (not colour alone).
- **Table**: header 40px on surface-200, 13px medium sentence-case labels; rows 44px, 14px text; zebra off; hover
  surface-200; selected brand-soft; mono only in id/json/code columns; sticky header.
- **Badge**: 22px tall, 12px medium, 6px radius, soft tint + border, dot optional.
- **Tabs**: 40px, 15px medium, 2px brand underline.
- **Sidebar item**: 36px, 20px icon + 15px label, 8px radius, active = surface-200 + brand icon; group labels 12px
  `--fg-muted`.
- **Sheet**: right side, 760px, 16px radius on the inner edge, header 64px with 20px title.
- **Empty state**: icon 32px in a 56px tinted circle, 17px title, 14px text, one action.

## Anti-patterns (do not)

- Text under 12px; caps mono labels; grey-on-grey below 4.5:1.
- Icon-only navigation without labels; hover-only affordances.
- Glow, glass or gradients on working surfaces (glass only allowed for the topbar backdrop).
- Raw hex in components: always tokens.
- Bouncy easing on tables and data.
