# PlxNative design system

This is an index, not a specification. Every claim below points at the file that actually enforces
it, because those files are checked by the compiler, by the lint gate, or by a test, and prose is
not. If this file and a pointer disagree, the pointer wins and this file is stale.

The full design and migration status lives in [docs/ui-system-migration.md](docs/ui-system-migration.md).
The rules you must follow when writing UI code live in
[rust-modules/src/ui/CLAUDE.md](rust-modules/src/ui/CLAUDE.md). Read that before touching a screen.

## The surface

One fixed surface: 1920x1080, `ui::consts::SCR_W` / `SCR_H`. There is no responsive work here and no
second viewport. Input is a webOS remote, so focus is a first-class state and hover is not a
discovery mechanism. Text is rasterized by the TV's own text engine, so there is no font stack to
pick and no web typography to tune.

Distance changes what legible means. `CAPTION` 24 is the stated floor for ordinary content, and
that number is a couch measurement rather than a taste call.

## Colour is two layers

From `ui/CLAUDE.md` rule 1, enforced in `rust-modules/src/ui/theme.rs`:

- A **role** says what a colour is for: `theme::TEXT_PRIMARY`, `theme::CONTROL_IDLE_FILL`,
  `theme::scrim(a)`. Roles are what call sites use.
- A **primitive** is a stop on the palette, private to `theme.rs`, added as an exact 8-bit code via
  `rgb8` and only when the palette genuinely has no such shade.
- Two roles landing on the same stop stay two roles. `ACCENT` and `TEXT_PRIMARY` are both Cool 0,
  and retuning the focus fill must not restyle every title on screen.
- Overlays are `with_a(WHITE, a)` on the measured alpha ramp. A new overlay is a weight, never a new
  hue.

No raw colour literal, anywhere. Need a shade that does not exist? Add a role with a doc line saying
what job it does. The two layers mirror the external PlxNative Design System project
(`tokens/primitives.css` plus `tokens/colors.css`), so a palette decision is one edit in each place.

## Size is a scale

From `ui/CLAUDE.md` rule 2, defined in `gfx/tokens.rs`'s `size` and named as `theme::size`. Nine rungs, and a size is a role rather than a
number:

| Rung | px | What it is for |
|---|---|---|
| `HERO` | 72 | the largest display type |
| `DISPLAY` | 48 | |
| `TITLE` | 40 | |
| `HEADLINE` | 32 | row and section headings |
| `BODY` | 28 | the hero meta line |
| `LABEL` | 26 | reading copy, including the hero synopsis via `ui::hero_synopsis` |
| `CAPTION` | 24 | the couch legibility floor for ordinary product content |
| `MICRO` | 22 | one-line de-emphasized labels only, never content |
| `DIAGNOSTIC` | 20 | `app::diagnostics` only, never chrome and never prose |

Exactly two carve-outs live outside the scale, both named and commented at their call site: the
player HUD's display title (`HUD_TITLE_SZ`) and the subtitle caption. Do not add a third.

Text is never hand-placed with a magic y. Use `ui::label::Label` for a single run,
`ui::text_view::TextView` for wrapped multi-line, or derive from `text::text_vcenter_y` /
`text::text_cap_band`. See `label.rs` for why: a guessed offset mis-centers the moment a string has
a descender.

Alert titles and reading text share the left padding edge (`theme::alert::TEXT_ALIGN`). This
applies to both decision dialogs and read-only panels. Button labels and paired value columns
keep their control-specific alignment; centering the panel does not center its prose.

## Space is a scale

`theme::space` has five steps. A distance between two things is one of them, chosen by how the two are related and not by how the page looks with it. Use one constant for a relation, on every page.

| Relation | Step | Example |
|---|---|---|
| Marks and words in one line | `XS` 8 | the dot in a heading and the words beside it |
| A small line above a title, buttons in a row | `SM` 16 | Type, Sort and Filter in the library |
| The top bar and the first row under it | `MD` 24 | the bar and the controls of Live TV |
| A heading and the cards or list it belongs to, a row of controls and a list that does not grow | `MD` 24 | "Recently Added" and its posters; the controls of Live TV and its list |
| Title, facts, description, action: the blocks of one header | `MD` 24 | the head of a collection's page |
| The inside of a card, edge to content | `MD` 24 | the plate behind an episode's text |
| The edge of a popped still and the plate under it, and that plate's edge and the first line of its text | `SM` 16 | an episode on a title's page |
| Two cards side by side in a row | `MD` 24 | Home's shelves |
| The edge of a popped card and the capitals of the text under it | `MD` 24 | a poster and its title; a portrait and its name |
| A row and the next one, a page's header and its first section | `LG` 40 | two shelves; a collection's art and its items |
| A thing that stays where it is and the cards beside it, from the edge of the popped card | `MD` 24 | the library's filter row and its wall; the seasons and their episodes; the alphabet rail |
| Two regions: columns side by side, the hero of a title's page and what is under it | `XL` 64 | a portrait and the text beside it |

A row that goes on past the edge shows a part of its next card. Four landscape stills of 414 with 24 between them fill the width between the margins, and 72 of the fifth show.

A wall divides the width it has evenly among its columns, so its gap follows from them and is never under 24. Its rows stand as far apart as its columns: 46 between six posters, 30 beside the alphabet rail, and 24 between four stills. The caption of the focused card keeps that from the row after it too.

**The edge of the screen is not a step.** Content keeps `MARGIN_X` 96 and `MARGIN_Y` 54 (5% of each side). A page without the top bar, or with the bar out of the way, starts at 54.

**How to measure.** From the visible edge of one thing to the visible edge of the other: the frame of a card or button, the top of the capitals and the baseline of text. Measure at rest. A heading that moves up with its focused card is measured to the card as it is drawn.

**A header that describes the focused item** never moves what is below it. Its room is set once for the page, by the most lines it can have there, and the distance to what follows is measured from the last of those lines. Text that many items do not have at all does not belong in it. (The caption under a focused card is different: its row makes room for it.)

**Room for the focus.** Whatever grows when it takes the focus, what is around it gives way by what it grows. A card grows by 1.09, whatever kind of card it is, a control by 1.07 and a block of text by 1.05. So no distance gets smaller, on any frame of a move. One rule does that, `card_row::give_way`: what comes before a popped card in its line moves back by what the card takes on that side, what comes after it moves on by what it takes on the other, and the card itself stays. It places the cards of a row sideways and the rows of a page or a wall up and down.

- To the left, to the right and upwards a card takes half of what its width or height grows by. Downwards it takes that and the height of the text under it, which is one number for a kind of card however many lines a title has.
- Where a name is always under the card, the rows keep their distance from the names. The card grows into the distance to its name, so nothing below it moves.
- A heading belongs to the row under it and moves up with it.
- A heading that can be pressed, such as the one over a title's collection, gets a face on focus that is taller than its text. The rows give way to the face as they do to a card, by `linked_heading::room`, until it stands 24 from the row above and from its own cards. The face grows out of the text as fast as they move.
- The buttons of a row or a column never stand closer than 16. **A move of the focus moves only the two it is between and what stands between them; everything outside stands still.** Only a button that opens to a label moves what is behind it, by as much as it gets wider. So each pushes the others by what the longest button of its line grows by, however long it is itself, and beside a short one there are a few pixels more than 16. The seasons of a show and the names of the libraries follow the same rule. A page says how large the buttons are and where the line stands, and `control_line::ControlLine` answers where each one is, for the drawing and the pointer. If the line stands against something that cannot move, such as the edge of a panel, it leaves the room to grow while it rests.
- Two kinds of control only change colour. The single button under a message, such as "Try again", has no other in its row to be told from; as soon as there is a second one, both grow. The value buttons over the library's wall (Type, Sort, Filter) stay as they are because the menu they open hangs from their edge.
- The columns under a title's About card stand 56 or more from what grows beside them, so only the one right of the languages moves.
- An episode's text gives way sideways by as much as its still, although it grows less, so that a move from one to the other moves no other episode.
- Rows of different heights take different room, so a move between two of them also moves the rows outside, one way and by no more than the difference.
- A block of text that is nearly as wide as the page, beside a picture, does not grow, because there is nowhere to go: a person's biography and the summary of a collection show their plate only.
- A control or a rail stays where it is, so the cards beside it start 24 from it and what a popped card takes on that side.
- Text that is always under a card may be wider than the card, as a name is under a portrait. Then the next card keeps the 24 from the text. That width is part of the kind of card (`RowStyle::cell_w`). The name of the focused card moves when it does not fit; the others are cut short.
- The text under a card has one place, its capitals 24 from the edge of the popped card. Under an episode on a title's page they stand 32 from it, because a plate is between them: what is next to the still is the plate, 16 from it, and the text is 16 inside the plate. It does not move when the card pops, and neither does the text that is always there, under an episode or a portrait.
- A pressed card dips to its resting size, and nothing around it moves.

**Why these steps.** A television is read from about 3 m, so its layout grids are twice as coarse as a phone's: 8 dp is 16 px on this canvas and 8 px is the smallest useful step. The steps grow by about 1.6, because two distances that differ by less look like a mistake and not like a rule.

## Legibility over artwork is a graded contract, not a vibe

This is the part most easily broken by accident, so it is the part worth knowing before you change a
backdrop.

Hero text is protected by a two-dimensional field, and the arithmetic is deliberately pure so a test
can grade it. `widgets.rs`'s `hero_scrim_a` doc says it plainly: the contract "is graded on it: this
is the arithmetic the anchor table in this module's tests reads, so the promise and the paint cannot
come from two different curves."

- Vertical ramp, [rust-modules/src/ui/landing_hero.rs](rust-modules/src/ui/landing_hero.rs):
  zero above `HERO_BASE_SCRIM_Y0` (0.34 of the screen, 367), `foot * MID_WEIGHT` at `KNEE_Y` (0.65
  of the screen, 702), and `foot = 0.30 + 0.64 * hero_a` at the bottom. The text stack builds upward
  from `TEXT_BOTTOM` 692 in a column of `COL_W` 660.
- Horizontal wedge plus a feathered bottom-right corner, `widgets.rs`: `hero_scrim_a` and
  `hero_scrim_right_a`, painted as three quads whose quad 0 to quad 1 seam is host-gradeable because
  it is the one structural bug the component can have.

Both halves scale by the screen's own hero fade, so the field leaves with the hero instead of
lingering over the shelves.

**Anything that changes what sits behind hero text must re-grade the anchor table.** Still artwork
has a knowable worst case, which is what the PMS `blur` hash is for. Video does not.

For text sitting directly on a piece of artwork, the answer is `art_scrim`: `STILL_SCRIM_H` 112 px
(or `STILL_SCRIM_H_1` 88 for one line) of near-black at `STILL_SCRIM_A` 0.78, fading upward and
clipped to the card's own rounded silhouette. Its doc records the decision and the reason: "a plain
label over an arbitrary video frame is a coin flip for legibility, and a capsule per label was the
alternative the design deliberately drops." Do not reintroduce per-label capsules or chips.

When the backdrop is something GL cannot read at all, controls use `ControlGround::Unkeyed`.

## Components, not per-screen draw code

`ui/` is the design system and screens are compositions of it. The table in `ui/CLAUDE.md` has a row
for every module, so a missing row means the table is stale.

Improve a component before forking one. If a shared widget almost fits, add a builder method or a
style variant. A genuinely new widget still lands in `ui/` as a reusable `View` so the next screen
gets it free.

A row of cards is `ui::card_row::Shelf`, which owns the distance between the cards, the pop, the give-way and
what is on screen, and answers the pointer from the same places it draws. A page gives it the faces of the
cards and the height the row starts at. The kind of card is a named `RowStyle`:

- `HOME` for poster shelves, and the single source of shelf motion
- `EPISODE` 414x233, the 16:9 landscape still
- `CAST` 190 circles

One kind of card has one size on every page, and every kind pops by `widgets::CARD_FOCUS_SCALE`.

A row or a column of buttons is `ui::control_line::ControlLine`, a value a page builds for each frame from the
sizes, the distance and the `CtlPop` of its buttons. Drawing, `place` and the pointer stops take their places
from it, so a page has no arithmetic of its own for them.

Tile text is `TileLabel::title(t)` or `TileLabel::titled(t, caption)`; the row shows it once it has made
room (`label_reveal`). Row headings are `theme::size::HEADLINE`, `consts::HEADING_H` above their cards on
every page.

Surfaces over a page stand on the page's own latched light: `widgets::panel_ground` draws the
underlay field the modal dim latched, windowed to the panel's rect and graded toward the panel
material under its frost. Backdrop-blur glass (`Glass::DYNAMIC_BACKDROP`) is chrome-only — the top
bar's track and the profile chip. See `docs/liquid-glass.md`.

## Navigation says where BACK goes, once

Every Settings-family route draws a crumb above its title: a left chevron and the name of the place
BACK returns to. `RouteLayout::draw_narrative` takes it as `Option<&str>` so a new route cannot
forget to answer, and `None` means BACK leaves the app entirely.

This replaced "Press [BACK] to return" across the family. The old hint spent a 60 px band restating
a key the remote already has, and could not say where the key went, which on a three-deep push is
the only part anybody needs. Keep the BACK-return `KeyHint` on read-only ALERT panels, where
it supplies their dismissal affordance; do not repeat it beside a route's return crumb.

First-run consent sizes its narrative from the complete disclosure and the related-link column.
Its contextual answer verbs share one horizontal row, separated from BODY-sized reading copy by
`space::MD`. Exceptional overflow scrolls with UP/DOWN while the selected answer stays focused.

## Where to look when you are changing something

| Changing | Read first |
|---|---|
| any screen | `rust-modules/src/ui/CLAUDE.md`, then `docs/ui-system-migration.md` |
| adding a screen | `docs/ui-system-migration.md` section (E) |
| a colour | `rust-modules/src/ui/theme.rs` |
| a size | `rust-modules/gfx/src/gfx/tokens.rs` (`mod size`, re-exported as `theme::size`) |
| a distance | "Space is a scale" above; `mod space` in `rust-modules/src/ui/theme.rs`, and the shared distances in `rust-modules/src/ui/consts.rs` |
| anything behind hero text | `rust-modules/src/ui/landing_hero.rs` and `widgets.rs`'s scrim section, then re-grade the anchor table |
| a horizontal row | `rust-modules/src/ui/card_row.rs` |
| playback UI | `rust-modules/src/player/CLAUDE.md` |
| Plex data feeding UI | `rust-modules/src/plex/CLAUDE.md` and `docs/pms-api.md` |
| known gaps against official clients | `docs/parity-gaps.md` |
