# Writing a huffi provider

A provider is a Rust struct that implements the `Provider` trait. It acts as
a data source for the launcher — every keystroke, the engine calls every
registered provider's `query()` method and blends the returned entries into
a ranked list.

Everything you need is re-exported from `huffi::engine::provider`, whose first
item is the trait itself. The rest is split by concern, so you only need to
follow the links the trait gives you:

| Module | Contains |
|---|---|
| `provider::entry` | `Entry`, `EntryBuilder`, `Rank`, `MatchField`, `Icon`, `QuerySuggestion` |
| `provider::action` | `Action`, `ExecMode`, and the code that performs a selection |
| `provider::collection` | engine-side registry and `QueryGroup` (rarely needed by a provider) |
| `provider::config` | config overrides applied to registered providers |

## The trait

```rust
pub trait Provider: Send {
    fn meta(&self) -> ProviderMeta;
    fn init(&mut self, ctx: InitContext) -> ProviderResult;
    fn query(&mut self, ctx: QueryContext) -> Arc<[Entry]>;
    fn handle(&mut self, ctx: HandleContext); // has a default no-op impl
}
```

### `meta()`

Returns a [`ProviderMeta`] describing the provider. Its `id` is a short,
unique name for the provider (e.g. `"desktop"`, `"calculator"`). It is used
in logs, select dispatch, and config lookup, and this is the **stable**
identity — it is never overridden by user config. The engine refuses to
register a provider with an empty `id`.

The remaining fields are overwritable by user config under
`[engine.provider.builtin.<id>]`: the display `name`, trigger `prefixes`,
the `enabled` flag, and `prefix_only`.

Use [`ProviderMeta::builder`] to construct it: the `id` is the only
required field, and everything else has sensible defaults. An empty `name`
resolves to the `id` at registration, the provider starts enabled, has no
prefixes, and is queried for every input.

```rust
fn meta(&self) -> ProviderMeta {
    ProviderMeta::builder("my-provider").build()
}
```

**`prefix_only`** — when `true`, the engine never calls your `query()`
unless the user's input matched one of your prefixes; the provider is
skipped entirely otherwise. Prefix-triggered providers can declare this
instead of answering every unprefixed keystroke, saving a call per
keystroke. [`CalculatorProvider`] and [`MetaProvider`] do this.

Prefixes are resolved once per query by the engine: the **longest** declared
prefix that the user's input starts with becomes the *global prefix* for that
query — there is at most one active prefix per query. When the user's input
starts with that prefix, `query()` is called with `prefix: Some("...")` and
the text *after* the prefix as `query`. If a provider's prefixes do **not**
contain the global prefix, it is called with `prefix: None` and the original
full query — the same as for providers with no prefixes at all.

Entries are fuzzy-matched against that `query` parameter, so a matching
provider's prefix is left out of scoring: typing `"= 2 + 2"` with prefix `"="`
fuzzy-matches the provider's entries against `" 2 + 2"`, not the full input.
Providers whose prefix did not match score against the full input instead. A
`.score()`-based entry isn't affected by any query either way.

The user can also mark a prefix as **exclusive** in the config file
(`[engine.provider] exclusive_prefixes = [...]`, see
[`CONFIG.md`](CONFIG.md)). When a query's global prefix is one of those, only
the providers declaring that prefix are called — every other provider, yours
with no prefixes included, is skipped for that keystroke. This is the switch
to flip when a prefixed mode should own the whole result list instead of
sharing it with the desktop entries; it is judged against the resolved
prefix, and is empty (off) by default.

The built-in [`ProvidersProvider`] (the *target prefix*, `\` by default and
configurable via `[engine.provider] target_prefix`) lets the user scope a
query to any single provider by id: `\desktop fire`
resolves to a *target* for the `desktop` provider, which is queried alone
with `prefix: Some("\\desktop ")` and `fire` verbatim as `query`. The target
token carries its separating space.

### `init(ctx)`

Called once at startup, before any queries are served. The `InitContext`
carries:

- `data_dir` — this provider's **own** data folder:
  `<data dir>/providers/<provider id>/`, created by the engine before
  `init()` runs (unless running in `--dry-run`). Use it to keep
  per-provider state (caches, indices, logs) without colliding with other
  providers — huffi never needs to know what you put there, and you never
  need to locate or create the folder yourself.
- `extra` — optional arbitrary config from
  `[engine.provider.builtin.<id>.extra]`. Not schema checked — your
  provider is responsible for interpreting it. Parse it with
  [`parse_extra_config`]: it returns `Ok(None)` when no `extra` was set,
  `Ok(Some(_))` when it parsed, and `Err(ProviderResult::Config { critical: false })`
  when it was present but invalid:
- `debug` — `true` when the app was started with `--debug` (`HUFFI_DEBUG`). Use it to opt into extra provider-specific diagnostics (for example printing Home Assistant events to stdout).

  ```rust
  #[derive(Debug, serde::Deserialize)]
  #[serde(default)]
  struct MyConfig { /* fields with #[serde(default)] */ }
  impl Default for MyConfig { /* your defaults */ }

  fn init(&mut self, ctx: InitContext) -> ProviderResult {
      match parse_extra_config::<MyConfig>(&ctx.extra) {
          Err(result) => return result,
          Ok(Some(config)) => self.config = config,
          Ok(None) => {}
      }
      // ...
  }
  ```

Use this for expensive one-time work:

- Scanning `.desktop` files
- Initialising a parser context (e.g. loading unit definitions for a
  calculator)
- Building an index, opening your own storage under `data_dir`

Return `ProviderResult::Config { msg, critical }` when the `extra` config
is present but invalid: a non-critical error logs a warning and the
provider continues with its defaults, a critical one disables the provider.
`ProviderResult::Unsupported` disables the provider when the platform can't
support it (e.g. a missing binary).

Since `init()` is only called once, keep `query()` as lightweight as
possible. Your provider holds arbitrary state — store everything you need
in your struct fields during `init()`.

### `query(ctx)`

Called on **every keystroke** while the user types. Return the entries your
provider wants to offer for the current input.

**Performance matters** — this runs for every keystroke. If the user types
quickly, `query()` is called rapidly. Avoid I/O, allocations in hot paths,
or expensive computation here. Cache everything in `init()`.

The `QueryContext` fields:

- `prefix` — `Some("...")` when the provider's declared prefix matched,
  `None` otherwise.
- `query` — the text after the prefix when a prefix matched, otherwise
  the full typed text.
- `original` — the full query as typed, including the prefix.
- `history` — the history recorded for the exact original query,
  precomputed once per query: the keys with their decayed and normalized
  scores, plus the query's confidence. Every provider answering a query
  sees the same view; use it to react to prior usage (e.g. hide or
  promote entries the user already used for this text). It is looked up
  under `original`, so a prefix-triggered provider still sees the history
  recorded for the full typed query, not for its stripped `query`.
- `known_history_keys` — every key ever used, independent of the typed query.
  Use it to reconstruct entries the current listing does not contain (the
  files provider does this); use `history` when the decision depends on
  the current text. Both Enter and accepting a Tab suggestion count as a
  use. It carries only keys, no scores, and is cached by the engine.
- `generation` — where you are in the app's lifetime: `generation.session`
  bumps each time the launcher is revealed for a round of typing, and
  `generation.query` bumps each time providers actually run (a keystroke
  that missed the engine's cache). See "Caching per session" below.

```
User types         prefix     query
──────────         ──────     ─────
""                 None       ""
"f"                None       "f"
"= 2 + 2"          Some("=")  " 2 + 2"
```

The global prefix is the longest matching prefix across **all** providers. So
if another provider declared the prefix `"=="`, typing `"== 2"` would activate
*that* prefix; a provider only declaring `"="` would then be called with
`prefix: None` and the full `"== 2"` query instead.

Return an `Arc<[Entry]>` rather than an owned `Vec`. A provider that builds its
entries once in `init()` should cache them in an `Arc<[Entry]>` and answer each
keystroke with `Arc::clone(&self.entries)`, which is a refcount bump instead of
a deep clone. Build a fresh slice only when the entries genuinely change per
query (as the calculator does); `Arc::from_iter(...)` collects into one without
an intermediate `Vec` when a chain is easier than a literal.

### Caching per session

Not every source belongs in `init()` — some, like the clipboard history,
change between uses but are too slow to reload on every keystroke. For
those, cache against `ctx.generation.session`: it bumps each time the
launcher is revealed, so the first query of each open window reloads and
every keystroke after that reuses the cached entries. The entries may go
slightly stale while the window stays open — that is the accepted
tradeoff. `CliphistProvider` is the reference pattern: remember the
session you loaded for, reload when it changes. `ctx.generation.query`
is available for finer-grained caching, but most providers only need the
session counter.

### `handle(ctx)`

Called when one of your provider's entries is selected by the user, in
addition to the entry's action. The `HandleContext` carries:

- `entry_id` — the id of the entry that was selected.
- `query` — the provider-relative [`QueryContext`] the selection was made
  under (same semantics as in `query()`).

The default implementation does nothing; override it to update provider
state or trigger behavior on selection. Since the engine reuses its cached
query reply for the selection, `handle()` will not see a fresh `query()`
call.

## Entries and `EntryBuilder`

Create entries with the [`entry()`] builder function:

```rust
entry("my-entry-id", "Display Name")
    // optional fields…
    .build()
```

### Builder methods

| Method | Type | Purpose |
|---|---|---|
| `.subtitle(s)` | `String` | Short qualifier shown under the title |
| `.comment(s)` | `String` | Long-form prose: a description, a caveat, a definition. **Not** shown by the default `entry.ui`; only a theme that declares a `comment` widget renders it |
| `.icon(name\|path)` | `String` / path | Icon to show. A string maps to a themed freedesktop icon name (see `.icon_name`); a `Path` to an explicit icon file (see `.icon_path`) |
| `.detail(key, value)` | `String`, `String` | Named display field, rendered by a theme onto a `detail-<key>` widget. Key must match `[a-z0-9-]+` |
| `.details(fields)` | iterable of `(String, String)` | Add several `.detail()` fields at once |
| `.variant(name)` | `String` | Pick a layout variant, e.g. `"list"`, resolving `providers/<id>/<variant>/entry.ui` |
| `.exec(args)` | `Vec<String>` | Shell command to run on selection (no terminal) |
| `.terminal_exec(args)` | `Vec<String>` | Shell command to run in a terminal |
| `.terminal_hold(args)` | `Vec<String>` | Shell command to run in a terminal that stays open after it exits |
| `.clipboard(value)` | `String` | Copy `value` to the clipboard on selection (configurable default wl-copy) |
| `.clipboard_command(args)` | `Vec<String>` | Run `args` on selection and pipe its stdout into the clipboard tool's stdin, for exact or binary data |
| `.cwd(path)` | path | Directory the exec action runs in, if it differs from the configured `working_dir` |
| `.history_key(key)` | `String` | Enable history tracking under this stable key |
| `.track_history()` | — | Enable history tracking under the entry's own id (for ids already namespaced by the provider) |
| `.set_query(query)` | `String` | Query suggestion applied when this entry is tab-selected, replacing the whole query |
| `.set_query_keeping_prefix(text)` | `String` | Query suggestion applied under the active prefix, which stays in front of it |
| `.action_set_query(query)` | `String` | Selection action: Enter replaces the query with this text and the launcher stays open |
| `.action_set_query_keeping_prefix(text)` | `String` | Same, but only the text under the active prefix is replaced |
| `.score(s)` | `f32` | Static score (no fuzzy matching) |
| `.match_fields(fields)` | `Vec<MatchField>` | Fuzzy-match these weighted text fields |
| `.match_field(text)` | `String` | Shortcut for a single fuzzy-match field at weight 1.0 |

Only one of `.score()` or `.match_fields()` may be used on a single entry.
If neither is called, the entry gets a default score of `1.0`.

**Fill in everything you know.** None of these methods is "extra" — the UI is
where display decisions get made, so a field you omit is information that can
never be shown, while one you supply is merely hidden until a theme asks for it.
Skip a field when you genuinely don't have a value for it, not to keep a row
short.

### Icons

`.icon()` describes the entry's icon without resolving it to an image — the
UI turns it into a widget. There are two sources:

- **`.icon_name(name)`** — a freedesktop icon theme name (e.g.
  `"firefox"`, `"accessories-calculator"`). The UI resolves it against the
  active icon theme, so theme fallbacks, SVG/PNG, and dark/symbolic variants
  all work for free. Passing a `&str`/`String` to `.icon()` is shorthand for
  this.
- **`.icon_path(path)`** — an explicit path to a PNG or SVG file, rendered
  verbatim. Passing a `Path`/`PathBuf` to `.icon()` is shorthand for this.

### Scoring modes

**`.match_fields(fields)`** — the standard choice. The entry is fuzzy-matched
against the user's query using [`nucleo`]. Each field has a weight that
controls its importance:

```rust
entry("firefox.desktop", "Firefox")
    .match_fields(vec![
        MatchField { text: "Firefox".into(),            weight: 1.0 },
        MatchField { text: "Browse the Web".into(),     weight: 0.5 },
        MatchField { text: "web browser".into(),        weight: 0.8 },
    ])
```

Fields are scored independently and combined as a weighted average. A match
in a higher-weighted field boosts the result more.

Nothing outside `fields` is searched. `title`, `subtitle`, `comment`, and
`details` exist to be *displayed*, and are invisible to the matcher unless you
list their text here — which is why the example repeats "Firefox" as both the
title and a field. If a comment should be findable by its wording, add it and
give it a weight.

**`.score(s)`** — a static score bypasses fuzzy matching entirely. The entry
gets a fixed base score that the history-blending step operates on. Useful
for entries that are always relevant regardless of query (e.g. a calculator
result), or for entries whose scoring is handled externally.

The value must lie in `0.0..=1.0`. Scores outside this range are passed
through as-is (never normalized), so a score above `1.0` would outrank the
best fuzzy match in the batch and a score below `0.0` would rank below an
empty-query baseline of `0.8`.

### History tracking

If an entry has a `history_key`, the engine records uses and boosts against
that key. Enter and accepting a `Tab` suggestion both count as uses, so over
time the ranking becomes personalised — frequently used entries rise for
their typed prefix.

Entries **without** a `history_key` still appear in results but are
invisible to the history model: they can't be boosted, deleted, or learned
from usage. This is appropriate for ephemeral or computed entries.

The `history_key` should be stable across restarts, same as `id`.

It should also be namespaced by your provider's id. The history store is a
single flat map shared by every provider, so a key carrying only a bare entry
id can collide with another provider's key: a desktop entry named `suspend`
and an actions entry named `suspend` would otherwise share one history record
and boost each other. Prefix the key with the provider id and a `-` separator.

| Provider id | History key example |
|---|---|
| `actions` | `actions-suspend` |
| `desktop` | `desktop-firefox.desktop` |
| `runner` | `runner-git status` |
| `unicode` | `unicode-2192` |
| `nix` | `nix-hello` |
| `files` | `files-/home/me/src/lib.rs` |

A provider whose entry ids already begin with the provider id (like
`unicode-…`, `nix-…`, and `meta-…`) can use the id itself as the key. The
builder offers `.track_history()` for exactly that case: it sets
`history_key` to the entry's own id, so the namespace is written once.
A provider that returns a single entry named after the provider, like the
calculator, can use the bare provider id. Don't invent a second namespace
like `huffi-…`; the provider id is the namespace.

Providers can read the history recorded for the current query from
`ctx.history` — in both `query()` and `handle()` — to react to prior
usage. The history is keyed on the original typed query (not the
prefix-stripped one) and is the same for every provider answering that
query. Each entry carries:

- `effective` — the decayed score of the key,
- `score` — that score normalized against the strongest key recorded for
  this query, so the top key reads `1.0` and the others scale down,
- `samples` — how many recorded uses back the score is built from.

`ctx.history.confidence()` scales from 0 (cold) toward 1 as the query's
keys accumulate uses. The engine builds the history once per query,
so iterating it is free of decay math.

`ctx.known_history_keys` is the complementary **unscoped** view: every key
ever used, whatever query it was used under, with no scores. Recorded
uses fan out to every prefix of the typed query — including the empty
one — so this is the store's global key index, cached and rebuilt only
when history changes. It answers "has this key ever been used?";
`ctx.history` answers "how relevant is this key to what I just typed?".
Keep the two separate: a provider that reconstructs entries from
`known_history_keys` should still let the engine's ranking use the scoped
`history`.

### Query suggestions

Setting `.set_query(query)` gives the entry a query suggestion. When it is the
currently selected entry and the user presses `Tab`, the UI replaces the
input with the suggestion and re-runs the search. Pressing `Tab` on an entry
without `set_query` does nothing.

Applying a suggestion also records the entry's `history_key` as a launch
under the query the user tabbed from. That is deliberate: repeated
completions are evidence that this row is useful for that text, so they can
raise its rank just like pressing Enter. The entry's action is not performed
and `Provider::handle` is not called. If the entry has no `history_key`, the
completion changes the query but records nothing.

The suggestion doesn't have to be a completion of what the user typed — it
can be a completely different query. This is useful for chaining entries
that produce a value.

If the suggestion refines the query that produced the entry, it belongs
*under the prefix the user typed* rather than replacing the whole query. Use
`.set_query_keeping_prefix(text)` for that: the UI puts the active prefix back
in front of it. Do not build the prefix into the text yourself — `prefixes` is
configurable per provider, so a provider that hardcodes its own prefix leaves
every suggestion pointing at a prefix the user may have replaced, and `Tab`
then jumps to a search that no longer reaches you.

```rust
entry("my-calculator", "4")
    .set_query_keeping_prefix("4")
    .score(1.0)
```

This is what the [`CalculatorProvider`] does, so pressing `Tab` on the `= 2 + 2`
result switches the input to `= 4` and lets you keep calculating without
retyping the `=` prefix — and keeps working for a user who configured
`prefixes = ["#"]`. The [`UnicodeProvider`] uses it in both directions: a row
found by name suggests its code point (`u+2603`), and a row found by code point
suggests its name (`snowman`).

A suggestion keeps the prefix that is *active*, not the provider's first one,
so a provider declaring several prefixes still lands on the one the user typed.

Tab is one of two triggers for a suggestion; the other is selection — see
[`.action_set_query`](#action-what-happens-on-selection) below. The two are
separate values: `.set_query` is what Tab inserts, `.action_set_query` is
what Enter inserts, and an entry may carry both.

### Action: what happens on selection

When the user selects an entry, its `Action` is performed:

- **`.exec(args)`** — spawns the command as a child process with stdout and
  stderr discarded. The first element of `args` is the program to run.
- **`.terminal_exec(args)`** — same, but the command is launched inside a
  terminal emulator (configurable default `kitty`) instead.
- **`.terminal_hold(args)`** — like `.terminal_exec`, but the terminal stays
  open after the command exits so its output remains readable. Uses the
  `terminal_hold` wrapper from `[engine.external]` (default
  `kitty --hold --`), which should be set alongside `terminal`.
- **`.clipboard(value)`** — passes `value` as the clipboard tool's argv,
  which is convenient for short text.
- **`.clipboard_command(args)`** — spawns `args` and streams its stdout
  into the clipboard tool's stdin. Use this instead of `.clipboard` when
  the payload is large or binary: it never puts the data in argv, and it
  preserves the source bytes exactly. The cliphist provider uses it to run
  `cliphist decode <id>` for its entries, including images.
- **`.action_set_query(query)`** — nothing spawns: Enter replaces the query
  with `query` (resolved against the active prefix, like Tab) and the
  launcher **stays open**, so a selection can chain into the next one. The
  selection itself is still recorded — launch history and
  `Provider::handle` run as for any other action. The value is independent
  of `.set_query`: Tab and Enter can insert different text.

All three exec builders set `Action::Exec { args, mode, cwd }`; the builders pick the
[`ExecMode`] for you (`Direct`, `Terminal`, `TerminalHold`), and the mode
decides which configured wrapper the argv is appended to at perform time.
`.action_set_query` sets `Action::SetQuery { suggestion }` instead — the UI
pulls the suggestion out of the entry and applies it, which is what keeps
the launcher open.

The directory the command runs in is resolved at perform time, first
existing candidate wins:

1. **`.cwd(path)`** — the entry's own directory (a leading `~/` expands).
   Chain it before or after the exec builder; it is merged when the entry
   is finished. The desktop provider sets it from the freedesktop `Path=`
   key. Calling it on an entry without an exec action has no effect.
2. **`working_dir`** from `[engine.external]` — the user's global override.
3. **`$HOME`** — the default, which keeps the resident daemon's spawns out
   of `/` (systemd's service cwd) without any configuration.
4. Otherwise huffi's own cwd is inherited, and an explicit candidate that
   doesn't exist is reported on stderr before moving on.

If no action is set, selection does nothing (`Action::NoOp`).

## Theming provider entries

Each entry row is rendered from the active theme's GTK Builder template
(`entry.ui`) and styled by the theme's stylesheet. Every row carries a
`provider-<id>` CSS class automatically, so rows that come from your provider
can be styled by users without touching templates — the class is the only
scoping there is, since a theme has one stylesheet for the whole panel:

```css
.provider-my-provider .row { border-left: 2px solid #cba6f7; }
.provider-my-provider .title { font-style: italic; }
```

Your class pairs with the row's built-in ones, which the renderer keeps on the
widget at all times: `row`, `title`, `subtitle`, `comment`, `score`, plus
`provider-<id>` and a `variant-<variant>` when the entry names a layout. The
matching `-selected` classes are *added* on selection rather than swapped in, so
a rule above applies to selected rows too.

One consequence: a rule scoped to your provider is more specific than any state
rule, so `.provider-my-provider .title { color: … }` outranks the theme's
`.title-selected` and keeps your colour on the selected row. Usually that is what
you want. When it isn't — if the theme's selection colour matters more than yours
— restate the state rule after yours; the two tie on specificity, so source order
decides:

```css
.provider-my-provider .title  { color: #1e1e2e; }
.row-selected .title-selected { color: @huffi_accent_color; }
```

A provider can also ship its own row layout in the **base theme**,
alongside the code that produces its entries, so every theme inherits a
layout custom for it out of the box:

```text
data/themes/default/providers/<your provider id>/
  entry.ui    # GTK Builder row template
  <variant>/
    entry.ui  # optional row template for one layout variant of this provider
```

Users override any of these by placing a file at the same relative path
inside their own theme (`~/.config/huffi/themes/<name>/providers/<id>/`).
Since provider ids are stable (never overridden by config), they double as
theme keys.

What the renderer binds onto a template, the ids you may declare in it, and the
order in which a row picks one are all covered in
**[`THEMING.md`](THEMING.md)** — read it before writing an `entry.ui` rather
than copying the ids out of the default one, since it also documents which ids
are optional and which are effectively required.

### Named details and layout variants

A title and a subtitle can't carry a structured result — a unit's quantity and
dimensionality, or a substance's dozen measured properties. Use `.detail()` for
those. Keys are provider-defined, so pick a vocabulary your result shape can
support (`quantity`, `dimensions`, `properties`, ...) and document it; a theme
then renders whichever subset it declares, by declaring a `detail-<key>` label:

```rust
entry("result", "1.609 km")
    .detail("quantity", "length")
    .detail("dimensions", "L")
```

```xml
<child>
  <object class="GtkLabel" id="detail-quantity">
    <property name="visible">false</property>
  </object>
</child>
```

Keys must match `[a-z0-9-]+`, since they become part of a GTK object id;
`EntryBuilder::detail` asserts this in debug builds, so a bad key shows up in
your tests rather than as a field that quietly never appears. There is no
catch-all widget: a template renders exactly the details it declares, so
users can drop any field they don't care about.

When different kinds of result want genuinely different layouts rather than
just a different set of details, add `.variant()`. It selects a more specific
template (see [`THEMING.md`](THEMING.md#which-template-a-row-uses)), and resolution
falls through one level at a time, so you only need to write the file that
actually differs.

**Choosing variant names.** A variant name is shared vocabulary, not a private
label, because the chain ends in a `variants/<name>/entry.ui` position that any
theme can fill: one file there serves every provider reporting `<name>`. That
only pays off if the name means the same thing across providers, so prefer names
describing the *layout* a row wants and that you can imagine another provider
also wanting:

```rust
entry("water", "water").variant("list")   // a row with a tall, wrapping detail
entry("lightyear", "lightyear")           // no variant: title + details is fine
```

Naming them after your provider's own result types (`unit-definition`,
`substance`) works too, but then only you can ever use them and that shared
position is dead weight. If a layout really is yours alone,
`providers/<id>/` already expresses it, and a variant name you don't share is
better expressed as not using `.variant()` at all. Either way, keep the
*provider-scoped* file for what your provider needs that a generic layout can't
do, and leave the shared position alone — it can only populate generic widget
ids, since a key like `detail-human` means nothing to a provider that doesn't
define it.

Rows also get `variant-<variant>` and `provider-<id>-<variant>` CSS classes, so
a variant can be styled without its own template — the first is
provider-independent, the second is specific to you. The bundled calculator
provider is the worked example: it names its three variants after *arrangements*
rather than after kinds of answer, so `providers/calculator/entry.ui` handles
most rows and the single `providers/calculator/info/entry.ui` adds a prose
comment for the substance and unit rows that have documentation to show. A date
gets no variant at all — a title plus a subtitle is already the stock row.

## Complete example: always-active provider

```rust
use std::sync::Arc;

use huffi::engine::provider::{
    Entry, InitContext, MatchField, Provider, ProviderMeta, ProviderResult, entry,
};

struct CustomDirProvider { entries: Arc<[Entry]> }

impl Provider for CustomDirProvider {
    fn meta(&self) -> ProviderMeta {
        ProviderMeta::builder("custom-dirs").name("Custom Dirs").build()
    }

    fn init(&mut self, ctx: InitContext) -> ProviderResult {
        self.entries = Arc::from([entry("projects", "Projects")
            .exec(vec!["xdg-open".into(), "/home/me/projects".into()])
            .match_fields(vec![
                MatchField { text: "Projects".into(), weight: 1.0 },
            ])
            .history_key("custom-dirs-projects")]);
        ProviderResult::Ok
    }

    fn query(&mut self, _ctx: QueryContext) -> Arc<[Entry]> {
        Arc::clone(&self.entries)
    }
}
```

## Complete example: prefix-triggered provider

See [`CalculatorProvider`] in the source — it triggers on `=`, evaluates
expressions with [`rink-core`], and returns a single entry with the computed
result as its title and a `.set_query_keeping_prefix(…)` query suggestion so
`Tab` chains calculations.

It's also the worked example for structured results. Rather than asking rink
for one formatted string, it takes the typed `QueryReply` and derives two
things from the kind it got back:

```rust
match eval(rink, ctx.query) {
    Ok(reply) => vec![self
        .base(&reply.to_string())          // rink's own one-line rendering
        .variant(variant_name(&reply))     // → a more specific template
        .details(details_from_reply(&reply)) // → named detail fields
        .score(1.0)],
    // A failed expression is a legitimate result: the error becomes the title,
    // and there's nothing to copy or re-query.
    Err(err) => vec![self.base(&err.to_string()).score(1.0)],
}
```

Two details worth copying:

- **Extract into named keys, not a format string.** `details_from_reply`
  returns a map, and `DETAIL_KEYS` lists what it can produce. A theme picks the
  subset it wants, so adding a field later is a provider change that no theme
  has to opt into, and renaming one is a breaking change you can see in
  `DETAIL_KEYS` instead of hiding inside a `format!`. Details the result
  doesn't have are simply absent, and templates already skip them.
- **Set the variant from the result kind, explicitly.** `variant_name` maps
  each reply kind to a kebab-case name by hand rather than deriving one from the
  enum, so rink's naming can't leak into theme paths and the set of themes you
  support stays visible in one `match`.

The provider takes no `.extra` config and its `InitContext.extra` is `None`, so
there is nothing to document in `config.toml`; the keys are user-visible through
the base theme instead (see [`THEMING.md`](THEMING.md)).

## Registering a provider

Register it on the [`Engine`] in `src/main.rs`, after `Engine::new`:

```rust
let mut engine = Engine::new(&data_dir, args.dry_run)?;
engine.add_provider(Box::new(MyProvider::default()));
```

`add_provider` creates the provider's `<data_dir>/providers/<id>/` folder (when not in
dry-run mode) and calls [`init(ctx)`][`init()`] before the provider is
queried. User-config overrides from `[engine.provider.builtin.<id>]` are
applied to the provider's [`meta()`] before init, and any `extra` config
is passed through `InitContext`. Built-ins are registered in
[`ProviderCollection::new_with_config()`] in `src/engine/provider/collection.rs`.

[`Engine`]: ../src/engine/mod.rs
[`ProviderCollection::new_with_config()`]: ../src/engine/provider/collection.rs
[`init()`]: #init
[`CalculatorProvider`]: ../src/engine/provider/builtin/calculator.rs
[`UnicodeProvider`]: ../src/engine/provider/builtin/unicode.rs
[`entry()`]: ../src/engine/provider/util.rs
[`ExecMode`]: ../src/engine/provider/util.rs
[`nucleo`]: https://github.com/helix-editor/nucleo
[`rink-core`]: https://github.com/tiffany352/rink-rs
[`THEMING.md`]: THEMING.md
