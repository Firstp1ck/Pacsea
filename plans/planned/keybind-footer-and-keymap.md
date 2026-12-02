# Keybind footer readability and a fully configurable keymap

**Status:** Planned, not started. Plan reviewed by Fable (2 rounds); all findings applied. Ready to implement.
**Branch / PR:** one branch `feat/keybind-footer-keymap` from `main`, one PR. Commits follow the [Work order](#work-order).
**Origin:** user request 2026-12-02 (screenshot of the news-mode footer, German locale) plus a council review of the footer.
**Inspected baseline:** `main` @ `7e245bce`. Line numbers below are from that commit; re-locate them before editing.
**How this plan was made:**
- A council of three independent read-only reviews: GPT Astra 6 (Codex), Claude Opus 5.5 (Claude) and Gemini 4 Neon (Pi-OpenRouter). The orchestrator checked the decisive claims against the code.
- The user settled the open decisions (see [Decisions](#decisions-answered-by-the-user-2026-12-02)).
- Claude Fable 5.2 reviewed the plan (see [Review record](#review-record)).

## Problem

The bottom keybind footer is hard to read and in places wrong. All three council members scored its readability 4/10. The user's screenshot came from an older build (`/usr/bin/pacsea`, 10 Aug). The problems below are still present on `main`.

**Layout and wording** (`src/ui/details/footer.rs`)

- **The news footer has hard-coded English.** `build_news_footer_lines` (`:809`) writes Global, Nav, Menus, News, Help, Exit, Move, Page, Options, Panels, Config/Lists, Mark read, Mark unread and Toggle read as literals (`:820-901`). The Ctrl+E label is English-only too (`:401`). German users see mixed languages.
- **Every news footer row ends in a stray `|`.** The news footer never calls `trim_trailing_separator` (`:739` vs `:954`).
- **The news footer's last row gets cut off.** `news_footer_height` counts lines instead of wrapped rows (`:1008`), but the renderer wraps (`:997`).
- **Entries can split across rows.** The package and news footers use `Paragraph` + `Wrap`, which can break one entry over two rows. The config-editor footer packs whole entries instead (`pack_editor_footer`, `:1077`).
- **The Normal-mode line reads like two headings.** The locale value `normal_mode.insert_mode` is `" Einfügemodus: "`, with a trailing colon, so the line shows "Normalmodus: [Esc / I] Einfügemodus: [j / k] bewegen".
- **The style is inconsistent.**
  - Separators are mixed: `|`, `,` from locale strings, `•` and `:`.
  - Headings differ: dim vs bold mauve, with or without a colon.
  - `key_labels.*` values carry leading spaces, which leaves three-space gaps after keys.
- **The package footer is crowded and disappears on short terminals.** It shows about 17 global keys on two rows in every context. Its reserved height is `rows.max(3) + 2` (`layout.rs:30-33`). The whole footer is hidden unless `bottom_container.height >= MIN_PACKAGE_INFO_H + footer_height` (`layout.rs:104-105`); `render_footer` has a second guard (`footer.rs:761`).

**Hints that are not true**

- **Ctrl+d never pages down with the default keys.** The global `cycle_pkgbuild_sections` (default `CTRL+D`) takes the key first, even with the PKGBUILD pane closed (`src/events/global.rs:1043-1048`). It does this in news mode too, because `pkgb_visible` is not reset there and `package_global_chords_apply` includes News (`global.rs:939-944`).
- **News-mode Ctrl+d/Ctrl+u move the wrong list.** They move the *package* selection instead of the news list (`src/events/search/normal_mode.rs:366-373`).
- **News R/U/T hints show where the keys don't work.** The hints are always shown, but the keys only work in Search Normal mode (`normal_mode.rs:670-688`).
- **Enter has the wrong label in installed-only mode.** It is labelled "Install" but starts removal (`footer.rs:355` vs `insert_mode.rs:328`).
- **Esc has the wrong label in news Insert mode.** It uses the fuzzy-search text `key_labels.toggle_normal` (`footer.rs:926`, also `help.rs:518`).

**Rebinding is silently ignored.** Twenty `KeyMap` fields are parsed and shown but not used by their handlers:

- 2 pane fields: `pane_left`, `pane_right`.
- 5 search fields: `search_add`, `search_install` in Insert mode, `search_focus_left`, `search_focus_right`, `search_backspace`.
- 7 recent fields: `recent_move_up`, `recent_move_down`, `recent_find`, `recent_use`, `recent_add`, `recent_to_search`, `recent_focus_right`.
- 6 install fields: `install_move_up`, `install_move_down`, `install_confirm`, `install_find`, `install_to_search`, `install_focus_left`.

The handlers match hard-coded keys instead (`src/events/recent.rs:343-376`, `src/events/install/mod.rs:157-187,310-365`, `insert_mode.rs:288-317`, `normal_mode.rs:398-408,486-487,528-536`). `NORMAL_MODE_FIXED_NAV_CHARS` and `is_bound_in_normal_mode` (`normal_mode.rs:854-925`) also hard-code `j`, `k`, Space and newline.

Several action keys can't be configured at all:

- Normal-mode `j`/`k` and Ctrl+d/Ctrl+u.
- Ctrl+E (AUR vote).
- Ctrl+Space (queue a downgrade).
- Space (bookmark in news).

**Coverage gaps**

- **Not in the footer:** Tab (`pane_next`), Ctrl+O (`show_operation`), the news Space bookmark, and menu digits 1–9.
- **Not in `[?]` help:**
  - `run_pkgbuild_checks`
  - Ctrl+E and Ctrl+Space
  - Normal-mode j/k and Ctrl+d/u
  - every news-mode feed, history and bookmark key
- **Wrong in `[?]` help:**
  - `recent_clear` is hard-coded as `Shift+Del` (`help.rs:731`).
  - Only `.first()` is shown for multi-chord actions (`help.rs:619,728`).

## Outcome

1. **The footer is a short, truthful quick reference for the current context.**
   - At most 3 rows.
   - Entries are never split across rows.
   - One separator style and one heading style.
   - Every string is translated.
   - It shrinks on short terminals instead of disappearing.
2. **`[?]` help is the complete reference.** It lists every configurable action with all its chords. Tests fail when an action is missing from help, the parser, or the shipped files.
3. **Every action key in the main views is configurable and honored.** Existing configs keep working, including the arrow aliases that only worked because they were hard-coded.
4. **Ctrl+d pages down whenever the PKGBUILD pane is not drawn.**

## Decisions (answered by the user, 2026-12-02)

| # | Question | Decision |
|---|---|---|
| D1 | Ctrl+D conflict | The global `cycle_pkgbuild_sections` consumes the key **only while the PKGBUILD pane is drawn**. Otherwise Normal-mode Ctrl+d pages down. No default changes. |
| D2 | Scope of "configurable" | **All action keys** in the main views, including the hard-coded ones. Not configurable: typing into the search or find box, digits 1–9 in numbered menus, and the hard-coded Ctrl+C emergency-exit fallback. |
| D3 | Compatibility when wiring the ignored keys | **Multi-line config plus a one-time migration.** Any action may appear on several lines; the first line replaces the defaults and later lines add chords. The skeleton ships every default chord. A one-time migration adds the missing alias lines to user files that still hold the old shipped value. |
| D4 | Footer layout | **Context row(s) first, then an optional PKGBUILD row, then the global row, at most 3 rows.** A fixed-width heading column. Accent heading for the focused context, dim heading for globals. Whole entries only, separated by ` · `. When space runs out, the lowest-priority entries drop first and `[?] All keys` always stays. |
| D5 | Delivery | One plan, one branch, one PR. |

**Orchestrator choices inside these decisions**

- **O1: news side panes reuse the package pane keys.** In news mode, the Recent pane shows history and the Install pane shows bookmarks. They use the existing `recent_*` and `install_*` bindings for movement, load, focus and back-to-search. The exact subsets are in [§4](#handler-to-field-map).
  - **Exception, user decision 2026-12-02:** deleting a bookmark gets its own setting, `keybind_news_bookmark_remove`, defaulting to `[Del, Shift+Del]`.
    - Today any modified Delete deletes a bookmark (`install/mod.rs:174`). The new defaults keep Del and Shift+Del working, and both can be rebound.
    - A separate field is needed because Shift+Del is `install_clear` in the "install" scope. Reusing `install_remove` would conflict with it there. The new field is in the "news" scope, so no conflict arises.
    - `d` does **not** delete bookmarks.
    - `install_clear` is not active in the bookmarks pane, so no key wipes all bookmarks.
- **O2: menu digits stay fixed.** They choose a position in the menu; they aren't actions.
- **O3: old shipped duplicate lines become extra chords.** Releases v0.4.0–v0.8.2 shipped `keybind_help = F1` followed by `keybind_help = ?`.
  - Under the new parser, both keys open help. Today only `?` does. The user confirmed this on 2026-12-02; F1 is a common help key.
  - The PR notes cover it, together with the other parser effects in [§5](#5-parser-semantics-and-migration-d3).

## Design

### 1. One footer model for all three footers

Generalize `EditorFooterItem` / `pack_editor_footer` (`footer.rs:1014-1124`) into a shared module `src/ui/details/footer_layout.rs`:

```rust
/// One bracketed key plus its label.
struct FooterEntry { key: String, label: String, priority: u8 }
/// A headed group: SEARCH, NEWS, PKGBUILD, GLOBAL, ...
struct FooterGroup { heading: String, accent: bool, entries: Vec<FooterEntry> }
/// Packed rows that fit `width`, at most `max_rows`.
fn pack_footer(groups: &[FooterGroup], width: u16, max_rows: u16, th: &Theme) -> Vec<Line<'static>>
```

**Packing steps, in order.** Split them into small helpers so each stays within the complexity and length limits.

1. **Heading column width** = the widest heading shown, plus 1, capped at 12 columns. A longer heading is shortened with `…`. Below 50 columns the heading column is dropped entirely and groups are separated by rows only.
2. **Pack each group into rows.**
   - Each group starts on a new row.
   - Continuation rows are indented to the heading column.
   - Entries are joined with ` · `. A row never starts or ends with a separator.
   - An entry that doesn't fit the rest of a row moves to the next row.
3. **Drop entries until the rows fit `max_rows`.**
   - If there are too many rows, remove the single lowest-priority entry across all groups. On a tie, remove the one nearest the end.
   - Remove any group left with no entries, along with its heading.
   - Repack and repeat.
   - Priority 0 entries are never removed.
4. **If priority-0 entries alone still need more rows than `max_rows`,** keep only the global group's priority-0 entries on one row.
5. **If a single entry is wider than a whole row,** cut its label (never its key) with `…`. If even the key doesn't fit, render nothing (0 rows).

Measure all widths with `Span::width`, never `.len()`.

**Height, defined once.** A single function in `footer_layout.rs` computes the footer height and is used by all layout code:

```rust
fn footer_rows(app: &AppState, width: u16, available: u16) -> u16
```

- **The function.**
  - It computes `max_rows = min(3, available.saturating_sub(MIN_PACKAGE_INFO_H + FOOTER_CHROME_ROWS))`.
  - `MIN_PACKAGE_INFO_H` is currently a function-local const (`layout.rs:99`); move it to module level so both places use it.
  - The reserved height is `rows + FOOTER_CHROME_ROWS`.
  - `0` means the footer is hidden.
  - Otherwise it returns `pack_footer(...).len()`.
- **Its callers.**
  - `calculate_layout_areas` (`layout.rs`, replacing `calculate_footer_height` and the `show_keybinds` rule at `:104-105`).
  - `render_news_details` (`details/mod.rs:125-129`).
  - `keybind_footer_top` (`details/mod.rs:33-45`).
  - The renderers, which draw exactly those rows with no `Wrap`.
- **Guards and dead code.** Drop the `.max(3)` minimum. Remove the `render_footer` guard at `footer.rs:761`, because the layout decides now. Delete `normal_mode_rows` (`layout.rs:49-74`); it has no effect, since `help_h` is 0 while the footer is hidden.
- **The `+2` rows** (`layout.rs:33`).
  - Today the footer reserves `rows + 2` and draws its text top-aligned at `x + 1`, which suggests one row sits on the container's bottom border.
  - In step 3, a `TestBackend` render decides the chrome constant.
    - If the footer sits above a border, the last footer row must sit directly above it with no blank row, and no footer text may overwrite the border.
    - If there is no border below the footer (Fable round 2 reads `footer.rs:756-797` that way), the constant is 0.
  - The resulting constant is named (`FOOTER_CHROME_ROWS`) and commented with the reason.
  - The test "reserved height = packed rows + `FOOTER_CHROME_ROWS`" is the oracle.

**Styling**

- **Heading:** bold. `th.mauve` when `accent`, otherwise `th.overlay1`.
- **Key:** today's `key_style`.
- **Label:** normal text.

**Chords shown**

- The footer shows an action's first chord, or a pair for movement such as `[↑/↓]`. Help shows all chords joined with ` / `.
- **Shadowed chords are omitted.** A chord is left out of the footer if a higher-precedence global binding consumes it in the current state. For example, Ctrl+d is shown for paging only while the PKGBUILD pane is not drawn; Ctrl+u still shows.
- **Exception to "every chord comes from the keymap":** the FIND row (Enter, Esc, Backspace inside a find box) and the MENU row (1–9, Esc) use fixed key labels, because those keys are not configurable (D2/O2).

Delete these once they have no callers: `trim_trailing_separator`, `add_keybind_entry`, `add_dual_keybind_entry`, `add_multi_keybind_entry`, `ENTRY_SEPARATOR`, `calculate_footer_height`.

### 2. What the footer shows

Priority 0 is always kept; priority 3 drops first.

**Context group.** It has an accent heading; exactly one is shown, chosen by mode and focus. When a dropdown menu is open, the MENU row replaces the whole footer.

| State | Heading | Entries (priority) |
|---|---|---|
| Package, Search, Insert | SEARCH | Move ↑/↓ (1) · Page (2) · Add (1) · Install, or Remove in installed-only mode (1) · Normal mode (1) · Fuzzy (2) · Downgrade, installed-only only (2) · Clear input (3) · AUR vote, AUR package selected only (3) |
| Package, Search, Normal | NORMAL | Move j/k (1) · Insert mode (1) · Add (1) · Install/Remove (1) · Page (2; shadowed chords omitted) · Downgrade, installed-only only (2) · Select h/l (3) · Delete (3) · Clear (3) · AUR vote, AUR package selected only (3) |
| Package, Recent | RECENT | Move (1) · Use (1) · Add (1) · Remove (2) · Find (2) · To search (2) · Clear (3) |
| Package, Install / Remove / Downgrade list | INSTALL, REMOVE or DOWNGRADE | Move (1) · Confirm (1) · Remove (1) · Find (2) · To search (2) · Clear (3) |
| Any pane while Find is active | FIND | Next match (1) · Cancel (1) |
| Dropdown menu open | MENU | Select 1–9 (0) · Close (0) |
| News, feed, Insert | NEWS | Move (1) · Page (2) · Normal mode (1) · Sort (3). Read/unread keys are not shown. |
| News, feed, Normal | NEWS | Move j/k (1) · Read (1) · Unread (1) · Bookmark (1) · Insert mode (1) · Toggle (2) · Page (2) |
| News, history pane | HISTORY | Move (1) · Use (1) · Remove (2) · Find (2) · To search (2) · Clear (3). Add stays inert, as today (`recent.rs:283`). |
| News, bookmarks pane | BOOKMARKS | Move (1) · Load (1) · Delete (1) · To search (2) |

Before finalizing the news rows, verify every entry against its handler. In particular, check whether Ctrl+F (fuzzy) affects news results (`state/app_state/methods.rs:307-332`); if not, it is not shown in news mode.

**PKGBUILD group.** Dim heading. Shown only while the PKGBUILD pane is drawn (helper in [§6](#6-behavior-fixes)). Entries: Section (Ctrl+D) (2) · Checks (Ctrl+K) (2) · Comments (Ctrl+T) (3).

**Global group.** Dim heading, always shown.

| Priority | Entries |
|---|---|
| 0 | `[?] All keys` · Exit |
| 1 | Next pane (Tab) · Options · Panels · Config/Lists |
| 2 | PKGBUILD (Ctrl+X, package mode) · Sort (package mode) · Show operation (only while an operation is hidden) |
| 3 | Reload · Updates · Status · Import · Export · Pi Scan (each only in a mode where it works; for example Shift+A is package-only, Shift+U opens the News dialog in news mode) |

The Insert/Normal toggle moves out of the global group, because the context row owns it. This removes the doubled Esc.

### 3. Locales

- **New namespace.** Add `app.footer.*` for headings and short labels. No colons, no leading or trailing spaces, short verbs. Reuse `app.actions.*` only where the wording fits.
- **Fix or delete old keys.**
  - Delete `normal_mode.insert_mode` if no caller remains; otherwise drop its colon.
  - Fix the German `normal_mode.updates`.
  - Strip leading spaces from `key_labels.*`, with a test that no footer or help label starts or ends with a space.
- **Languages.** en-US is the source. de-DE gets real translations. hu-HU copies the English string. Keys deleted by the plan are removed from all three. The locale key-parity tests stay green.

### 4. Keymap: every action configurable and honored

**New `KeyMap` fields.** Defaults equal today's hard-coded keys. The prefixes put each one in the right `keybind_scope`:

| Setting | Default | Scope |
|---|---|---|
| `keybind_search_normal_move_up` / `_move_down` | `k` / `j` | search_normal |
| `keybind_search_normal_page_up` / `_page_down` | `CTRL+U` / `CTRL+D` | search_normal |
| `keybind_search_aur_vote` | `CTRL+E` | search |
| `keybind_search_add_downgrade` | `CTRL+Space` | search |
| `keybind_news_feed_bookmark` | `Space` | news |
| `keybind_news_bookmark_remove` | `Del`, `Shift+Del` (two lines) | news |

Each new field needs entries in:

- `KeyMap` and its defaults (`src/theme/types.rs`)
- `apply_keybind` (`parse_keybinds.rs`)
- `keybind_chords_for_key` (`state/config_editor/values.rs`)
- `EDITABLE_KEYBINDS` (`theme/config/schema.rs`)
- `config/keybinds.conf` and `KEYBINDS_SKELETON_CONTENT` (`theme/config/skeletons.rs`)
- the config-editor locale labels

#### Handler-to-field map

Every arm listed here switches from a literal `KeyCode` to `matches_any(&ke, &km.<field>)`. Arm order stays the same, so precedence does not change.

- **Directional rule:** where a pane has its own focus field, that field is used. `pane_left`/`pane_right` cover the directions that have none.

| Context | Today's literal arm | Field |
|---|---|---|
| Search Insert (`insert_mode.rs`) | Left / Right (`:288-293`) | `search_focus_left` / `search_focus_right` |
| | Backspace (`:313`) | `search_backspace` |
| | Enter (`:317`) | `search_install` |
| | Space (`:303`) | `search_add` (package mode only) |
| | Ctrl+Space (`:294`) | `search_add_downgrade` (package mode only) |
| | Ctrl+E (`:167-173`) | `search_aur_vote` (package mode only) |
| Search Normal (`normal_mode.rs`) | j / k (`:350-364`) | `search_normal_move_down` / `_move_up` |
| | Ctrl+d / Ctrl+u (`:366-373`) | `search_normal_page_down` / `_page_up` |
| | Left / Right (`:528-536`) | `search_focus_left` / `search_focus_right` |
| | literal Enter next to `search_install` (`:486-487`) | `search_install` only |
| | Space (`:398-408`) | `search_add` in package mode; `news_feed_bookmark` in news mode, moved into `handle_news_mode_keybindings` (`:670`) |
| | Ctrl+Space (`:399`) | `search_add_downgrade` |
| | Ctrl+E (`:782`) | `search_aur_vote` |
| Recent and news history (`recent.rs:343-376`) | j/↓, k/↑ | `recent_move_down` / `recent_move_up` |
| | `/` | `recent_find` |
| | Esc | `recent_to_search` |
| | Left (wrap to install) | `pane_left` |
| | Right | `recent_focus_right` |
| | Space | `recent_add` (inert in news mode, as today) |
| | Enter | `recent_use` |
| Install / Remove / Downgrade (`install/mod.rs:310-365`) | j/↓, k/↑ | `install_move_down` / `install_move_up` |
| | Enter | `install_confirm` |
| | `/` | `install_find` |
| | Esc | `install_to_search` |
| | Left | `install_focus_left` |
| | Right | `pane_right` |
| | literal Delete (`:351`) | `install_remove` |
| News bookmarks (`install/mod.rs:157-187`) | j/↓, k/↑ | `install_move_down` / `install_move_up` |
| | Enter (load) | `install_confirm` |
| | Delete (any modifier) | `news_bookmark_remove` (exact modifiers; defaults Del, Shift+Del) |
| | Esc | `install_to_search` |
| | Left | `install_focus_left` |
| | Right | `pane_right` |
| | Tab | `pane_next` (already) |
| | — | `install_clear` and `install_find` are **not** active here |

Other rules for the wiring:

- **`is_bound_in_normal_mode`** (`normal_mode.rs:854-925`): remove `NORMAL_MODE_FIXED_NAV_CHARS` and build the check from the keymap fields, including the new ones. A rebound old key must no longer be swallowed.
- **Mode gates:**
  - `search_add`, `search_add_downgrade`, `search_install` and `search_aur_vote` act only in package mode.
  - `news_feed_*` act only in news mode.
  - Test both, so a rebound key in one mode never reaches the other mode's action on hidden results.
- **Insert-mode text rule.** This applies only to fields matched inside `handle_insert_mode`'s own match: the Search Insert rows of the map, plus `search_move_*`, `search_page_*` and `search_insert_clear`. For those fields, a chord matches in Insert mode only if it is:
  - a chord with a Ctrl, Alt or Super modifier,
  - a non-character key (arrows, Enter, Backspace, Del, PgUp/PgDn, F-keys, Tab, Esc),
  - or Space.

  Every other unmodified character is typed as text.

  The global handler (for example `?` help), `toggle_fuzzy`, `search_normal_toggle` and `handle_shift_keybinds` keep today's precedence and are not affected. So `?` and Shift+O/P/C still act in Insert mode, as today.

  Document the rule in `keybinds.conf` comments and help. Tests:
  - Space adds by default.
  - With `search_add = a`, you can still type `a`.
  - `?` and Shift+O still act in Insert mode.
- **Key normalization.** Map `Char('\n' | '\r')` to Enter before matching. After that, modifiers must match exactly, using the shared `matches_any`. The install pane's local matcher (`install/mod.rs:290-308`) is replaced by `matches_any`; keep its Shift handling for uppercase letters and cover it with a test.
- **Intended behavior changes.**
  - Modified variants of formerly literal keys no longer match, in any pane. Today several arms ignore modifiers:
    - `(Char('j'), _)` in Search Normal (`normal_mode.rs:350,358`);
    - `j`/`k`, Up/Down, Esc and Enter in Install (`install/mod.rs:311-365`);
    - j/k in Recent;
    - Space and Enter in Insert (`insert_mode.rs:303,317`).

    For example, Ctrl+j no longer moves the selection.
  - Bookmark delete keeps Del and Shift+Del but no longer reacts to other modified Delete chords, such as Ctrl+Del. Both go in the PR notes. Test that Del and Shift+Del delete one bookmark, and that `d` and the `install_clear` chord delete nothing.
- **Multi-chord defaults.** The compiled defaults list every key a handler accepts today, for example `[k, Up]` / `[j, Down]` and Install remove `[Del, d]`. These default changes land in **step 1**, together with the migration table that depends on them.

Unchanged: the Ctrl+C fallback exit, text input and menu digits (D2).

### 5. Parser semantics and migration (D3)

**Parser.** `parse_keybinds` runs once per settings load (`theme/settings/mod.rs:127-143`).

- Within that call, the first line for an action replaces the defaults; later lines append, skipping duplicates. Aliases count as the same action.
- This replaces `assign_keybind` and `assign_keybind_with_duplicate_check`.
- It changes existing files in three ways, each covered by a parser test and the PR notes:
  1. **Repeated lines add.** Old shipped files with `keybind_help = F1` then `keybind_help = ?` give `[F1, ?]` instead of `[?]` (O3).
  2. **Later lines no longer override.** A user who overrode a line by adding a later one now gets both chords. If two actions were swapped that way, one chord can be bound to two actions, and arm order decides. At startup, log a `warn` naming each chord bound to two actions in the same scope, unless the compiled defaults already bind that same pair to that chord (for example `news_mark_read` and `news_feed_mark_read` both on `r`). Behavior stays as described.
  3. **A single line now replaces the `_remove` defaults.** For `recent_remove` and `install_remove`, a single custom line used to append to the defaults (`[d, Del, x]`) and now replaces them (`[x]`).

**Skeleton.**

- `config/keybinds.conf` and `KEYBINDS_SKELETON_CONTENT` list every default chord, one line each.
- Add the missing `keybind_recent_clear` to the skeleton constant.
- Add a header comment that explains multi-line bindings.
- Include the migration marker line (below).

**One-time migration.** This is a new function in `settings_ensure.rs`.

- **Startup order.** The migration must run **before** the keymap is loaded. Otherwise a v0.8.2 file parses to `recent_move_up = [k]` and the arrows don't work for the whole first session after an upgrade.
  - Today `run_startup_config_preflight` (`init.rs:136-142`) calls `settings()` before `ensure_settings_keys_present`, which is where `ensure_keybinds_present` runs (`settings_ensure.rs:478`). `app.keymap` comes from that first `settings()` (`init.rs:305`).
  - New order:
    1. `maybe_migrate_legacy_confs`
    2. **keybind migration**
    3. `ensure_theme_keys_present`
    4. `settings()`
    5. `ensure_settings_keys_present`
- **Marker.** The migration runs once, gated by the marker line `# pacsea-keybinds-migration: 1`.
  - It is matched as an exact full line.
  - If the marker is present, the migration does nothing. Otherwise it applies the table, then writes the marker.
  - In the skeleton, the marker sits in the header block, followed by a blank line. This way `ensure_keybinds_present` can never copy it above a missing key (`settings_ensure.rs:545-565`); a test asserts that `ensure_keybinds_present` never writes the marker.
  - New skeletons already contain the marker. A user who later deletes an added alias keeps it deleted.
- **Table.** It lives in code and has exactly these rows (derived from compiled defaults that have more chords than the v0.8.2 skeleton shipped):

  | Action | Old shipped value | Lines added |
  |---|---|---|
  | `keybind_recent_move_up` | `k` | `Up` |
  | `keybind_recent_move_down` | `j` | `Down` |
  | `keybind_install_move_up` | `k` | `Up` |
  | `keybind_install_move_down` | `j` | `Down` |

  Recheck this list against the final defaults from step 1. If more rows appear, add them and say why in the commit.
- **Rule for each row.** If the file has exactly one line for the action (aliases included) and its chord equals the old shipped value, insert the alias line directly after it. Otherwise leave that action alone; the user changed it or already has several lines.
- **Writing.**
  - Expose `atomic_write` from `patch.rs` as `pub(crate)` instead of duplicating it.
  - That writer renames a fresh 0600 temp file over the path (`patch.rs:435-451,523-531`), so the migration first checks `fs::symlink_metadata`:
    - **Symlink:** write atomically to the canonicalized target, so the link stays a link (for example into a dotfiles repo).
    - **Read-only file:** skip the migration with a `warn`; the file is not replaced.
    - **File mode:** keep the original mode on the replacement, never silently 0600.
  - On any other failure (unreadable file or rename failure), log a `warn` naming the file and the error. Startup continues with the in-memory parse. Never crash.
  - Log the number of added lines at `debug`.
- **Oracle.** Commit the v0.8.2 `keybinds.conf` (`git show v0.8.2:config/keybinds.conf`) as a test fixture. Assert that migrate-then-parse equals the compiled defaults, except for the documented differences: `help` gains F1 (O3), and `exit` keeps CTRL+Q from the file.

**Config editor** (`theme/config/patch.rs:311`, `replace_in_place`). For `keybinds.conf` only:

- Rewrite only the **first** matching line and keep the others, so editing the primary chord no longer collapses aliases.
- If the new value equals one of the remaining lines for the same action, remove that duplicate line.
- `settings.conf` and `theme.conf` keep today's behavior.
- Check "reset to default" with several lines: it must restore the full default list, one line per chord.

### 6. Behavior fixes

- **D1: one helper for "PKGBUILD pane drawn".** `pkgbuild_pane_drawn(app) = app.pkgb_visible && app.app_mode == Package`. Use it in three places:
  - the `cycle_pkgbuild_sections` match (`global.rs:1043`), so Ctrl+d falls through otherwise;
  - the footer's PKGBUILD group;
  - the footer's shadowed-chord rule.

  Test it in package mode with the pane open and closed, and in news mode with `pkgb_visible` left true.
- **News Normal-mode paging** calls `move_news_selection(app, ±10)` (`normal_mode.rs:366-373`).
- **Ctrl+F in news mode:** see the check under [§2](#2-what-the-footer-shows).
- **Help fixes:**
  - Read `km.recent_clear` instead of the hard-coded `Shift+Del` (`help.rs:731`).
  - Label Esc with Normal/Insert mode, not `toggle_normal`.

### 7. Help overlay (`src/ui/modals/help.rs`)

- **Show all chords** of every action, joined with ` / `.
- **Add the missing entries:**
  - `run_pkgbuild_checks`
  - AUR vote and downgrade queue
  - Normal-mode move and page keys
  - the Insert-mode text rule
- **Add a News section:**
  - feed keys in Normal and Insert mode
  - history (shared `recent_*` subset)
  - bookmarks (shared `install_*` subset)
- **Add one line** for menu digits 1–9 and Esc to close.

### 8. Drift guards

The existing `every_schema_keybind_resolves_through_chord_lookup` test (`src/state/config_editor/tests.rs:251-261`, from `d5dae172`) only checks the schema against the lookup. Add four tests:

1. **Parser round-trip.** Every `EDITABLE_KEYBINDS` key, given a test chord, changes exactly its own field through `parse_keybinds`.
2. **Shipped files agree.** `config/keybinds.conf` and `KEYBINDS_SKELETON_CONTENT` hold the same keys and chords.
3. **Skeleton matches compiled defaults.** The parsed skeleton equals `KeyMap::default()` (`build_default_keymap` is private), with one documented exception: `exit` (compiled Ctrl+C, shipped CTRL+Q). Changing that default is out of scope.
4. **Help covers every key.** Each help builder records the canonical keybind keys it renders. Their union must equal `EDITABLE_KEYBINDS` minus an explicit exclusion list, with a reason for each exclusion.

## Tests

Bug-fix rule from `CLAUDE.md`: write each regression test first, see it fail, then fix.

- **Footer packing.**
  - Unit tests, plus `TestBackend` tests where rendering matters.
  - At widths 40, 80, 120 and 200, in en-US and de-DE, check that:
    - no row exceeds the width;
    - no row starts or ends with a separator;
    - no entry is split across rows;
    - the reserved height equals packed rows plus `FOOTER_CHROME_ROWS`;
    - priority-0 entries survive, using the step-4 fallback when needed.
  - The heading column is dropped below 50 columns.
  - A group whose entries were all dropped also loses its heading.
- **Footer content.** One test per state in the §2 table:
  - the expected entries appear and other contexts' entries don't;
  - shadowed chords are omitted;
  - with a rebound keymap, the footer shows the configured chord.
- **News footer regressions:**
  - no stray separator;
  - wrapped height is correct;
  - no English literals under de-DE.
- **Short terminal.** The footer shrinks to the available rows and hides only below `MIN_PACKAGE_INFO_H + FOOTER_CHROME_ROWS + 1`. The toast stays above it.
- **Handlers.** For every row of the handler-to-field map:
  - the configured chord triggers the action;
  - after a rebind, the old key no longer does;
  - defaults accept every unmodified key accepted today, plus Shift-uppercase letters.

  Also test:
  - the Insert-mode text rule in both directions;
  - the mode gates;
  - D1 in all three states;
  - news Normal-mode Ctrl+d/u move `news_selected`.
- **Parser:**
  - first line replaces, later lines append, duplicates are skipped, aliases merge;
  - the three behavior changes in §5;
  - the conflict `warn`.
- **Migration:**
  - the v0.8.2 fixture migrates to the oracle;
  - a second run changes nothing;
  - an alias deleted after migration stays deleted;
  - a user-changed value is left alone;
  - a file that already has several lines is left alone;
  - the v0.8.2 fixture run through `run_startup_config_preflight` returns a keymap with Up/Down on the **first** call;
  - `ensure_keybinds_present` never writes the marker;
  - a read-only file (mode 0444) is left unchanged with a `warn`, and startup continues;
  - a symlinked `keybinds.conf` stays a symlink, and its target is migrated;
  - the file mode is preserved;
  - a config-editor edit keeps the alias lines;
  - "reset to default" writes every default chord.
- **Drift guards:** the four tests in §8.

**Pinned tests to update deliberately, not delete:**

- `global_shift_shortcuts_appear_in_globals_footer` (`footer.rs:1405`): Shift actions are in help, and in the footer when width allows.
- `toggle_hint_names_target_mode` (`footer.rs:1517`).
- `config_editor_footer_rows_fit_width_and_match_reserved_rows` (`footer.rs:1458`): extend it to all footers.
- `toast_renders_above_keybind_footer` (`src/ui.rs:~735`): it searches for the text "Globals".
- `footer_fits_wrapped_lines_at_140_columns` (`src/ui.rs:~1019`).
- The help Basics test (`help.rs:~972`).
- Parser tests `parse_keybinds.rs:475-1053`. `test_assign_keybind_with_duplicate_check` (`:1020`) is rewritten for the new semantics, because its function is deleted.
- The config-editor extra-chord tests (`state/config_editor/values.rs:424-442`).

## Work order

These are commits on one branch. Each commit must build and pass its focused tests. The full suite runs at the end.

1. **Config compatibility.** Parser semantics, multi-chord compiled defaults, skeleton and shipped file, the one-time migration with its fixture oracle, the config-editor first-line edit, and drift guards 1–3. Key handling is unchanged in this commit: handlers still use their literal arms, and the extra default chords are only data.
2. **Keymap wiring.** New `KeyMap` fields, the handler-to-field map, `is_bound_in_normal_mode`, mode gates, the Insert-mode text rule, D1 and news paging, plus handler tests.
3. **Footer.** Shared `pack_footer`, `footer_rows` and the context/priority model. Move the package, news and config-editor footers onto it; decide `FOOTER_CHROME_ROWS`; delete the old helpers.
4. **Locales** (§3).
5. **Help completion** and drift guard 4 (§7–8).
6. **Full verification, visual check, PR.**

## Verification

From the repository root, on the final tree, through the host launcher:

```sh
t3-build cargo fmt --all
t3-build cargo clippy --all-targets --all-features -- -D warnings
t3-build cargo check
t3-build cargo test -- --test-threads=1
```

**Visual check.**

- Run the TUI headless in `tmux` at 80×24, 120×30 and 200×40, in en-US and de-DE.
- Capture each state with `tmux capture-pane -p -e`, render it to PNG, and show it in the chat.
- States:
  - Search Insert and Normal
  - Recent
  - Install
  - News feed Insert and Normal
  - News bookmarks
  - PKGBUILD open
  - a dropdown open
- Use an isolated `HOME`/`XDG_CONFIG_HOME` under `/mnt/SSD_NVME_4TB/Development/Build/tmp/`. Never use the real config.

**Migration check.** Copy the v0.8.2 `keybinds.conf` into the isolated config dir and start the app twice. Confirm that:

- the alias lines and the marker were added once;
- the arrows move in Recent and Install;
- deleting an alias line and restarting keeps it deleted.

## Risks

- **Startup writes to a user file.** Keep the migration marker-gated, atomic and fail-soft. It changes only exact old shipped values.
- **Parser semantics change.** O3 and the §5 effects are visible to users. The PR notes list them, and the startup `warn` exposes same-scope double bindings.
- **Insert-mode rule.** Users who bind a plain letter to an action get text input in Insert mode. Help and the config comments document this.
- **Fewer keys in the footer.** Shift actions dropping out at narrow widths can surprise users who learned them there. Help keeps them.
- **Ctrl+Space.** Some terminals send it as `Ctrl+@` or NUL. Today's literal arm has the same limitation; it is not changed here.
- **Clippy limits.** `keybind_chords_for_key` and `apply_keybind` are already long. Split them by scope if new arms push them over the 25 cognitive-complexity or 150-line limits.

## Out of scope

- Searchable help.
- A column/grid footer.
- A "compact footer" setting.
- Changing any default chord, including the compiled `exit` default.
- Making Ctrl+C or menu digits configurable.
- **Pre-existing weaknesses**, for separate issues:
  - `ensure_keybinds_present` is alias-unaware and writes non-atomically (`settings_ensure.rs:613`).
  - `news_mark_read` and `news_feed_mark_read` share `r` in the "news" scope.
  - Space and Enter in news Insert mode act on hidden package results. The mode gates in §4 fix this as a side effect.
  - Conflict validation only checks within one scope.
  - The blocking `curl_text`/`fs::write` in the news bookmark handler (`normal_mode.rs:418-428`).

## Review record

### Council (2026-12-02)

| Delegate | Readability score |
|---|---|
| GPT Astra 6 (Codex) | 4/10 |
| Claude Opus 5.5 (Claude) | 4/10 |
| Gemini 4 Neon (Pi/OpenRouter) | 4/10 |

**All three agreed on:**

- the screenshot came from an old build;
- the news footer's English literals, stray separator and clipped height;
- the Ctrl+D shadowing;
- R/U/T shown out of context;
- missing Tab/Ctrl+O hints;
- the help gaps;
- reusing the config-editor packer;
- a context-first footer with `[?]` for the rest.

**Found by one or two members and confirmed:**

- the ignored keymap fields (Astra, Neon);
- news Ctrl+u/d moving the package list (Neon);
- the installed-only Enter label (Astra, Neon).

### Plan review round 1: Claude Fable 5.2, score 6/10

All 16 findings were accepted, and the blocking ones were checked against the code:

- **Migration not one-time** (blocking, confirmed at `init.rs:137-140`): added the marker gate and the "deleted alias stays deleted" test.
- **Insert-mode rule false for Space** (blocking, confirmed at `insert_mode.rs:303` before the text arm): wrote the exact rule and tests for both directions.
- **Parser changes undeclared** (confirmed: v0.8.2 ships `keybind_help = F1` then `= ?`): listed the three effects, decided O3, and added the startup conflict `warn`.
- **Missed arms and an undefined mapping**: added the handler-to-field map, the directional rule and `is_bound_in_normal_mode`.
- **D1 gate**: changed to "PKGBUILD pane drawn" with one helper.
- **Mode gates**: added for package-only and news-only actions.
- **Height**: identified the real gate (`layout.rs:104-105`), defined one `footer_rows` and a measured `FOOTER_CHROME_ROWS` oracle, and decided to drop `.max(3)` and delete `normal_mode_rows`.
- **Packing**: wrote ordered steps, a heading cap, a narrow-width rule and the fixed-key exception.
- **Drift guards**: added three tests plus the help guard, and corrected the commit reference to `d5dae172`.
- **Migration table and oracle**: listed the four rows, added the v0.8.2 fixture, and moved the default changes into step 1.
- **Corrections and details**:
  - "18 fields" corrected to 20;
  - O1 subsets made explicit;
  - key normalization;
  - the pinned-test list;
  - footer table gaps;
  - §5 details: `atomic_write` exposed, duplicate-line removal, the legacy-parse question is moot.

### Plan review round 2: Claude Fable 5.2, score 7/10 as written, about 9/10 with N1–N3 fixed

Round 2 checked only the round-1 fixes:
- 13 of 16 were fixed.
- #2, #13 and #16 were partly fixed.
- Six new issues came from the revision.

All six were accepted and applied:

- **N1: startup order.** The keybind migration now runs before `settings()` loads the keymap. Before, the arrows didn't work for the first session after an upgrade. The marker sits in the skeleton header, and a first-call preflight test checks this.
- **N2: the writer.** The migration checks the path before writing:
  - a symlink is written through to its target;
  - a read-only file is skipped with a `warn`;
  - the file mode is preserved.

  `atomic_write` alone would have replaced symlinks and read-only files.
- **N3: Insert-mode text rule.** It now covers only the fields matched inside `handle_insert_mode`. `?`, the Shift menu keys, `toggle_fuzzy` and the Normal-mode toggle keep today's precedence.
- **N4: the exact-modifier change** is declared for every pane, and the handler test is reworded to match.
- **N5: the startup conflict `warn`** skips pairs that the compiled defaults already bind to the same chord.
- **N6: chrome rows.** `FOOTER_CHROME_ROWS` is subtracted in `max_rows` and in the short-terminal threshold. `MIN_PACKAGE_INFO_H` moves to module level. The constant is 0 when no border is drawn below the footer.

Also applied:
- The skeleton guard uses `KeyMap::default()`.
- The user's bookmark-delete decision (`keybind_news_bookmark_remove` = Del, Shift+Del), added after round 2 started.

**Known limitation:** the bookmark match moves ahead of the menu toggles in `handle_news_mode_keybindings`. With default keys this has no effect.

Per the two-round review limit, there is no third plan review. The implementation review covers these points.
