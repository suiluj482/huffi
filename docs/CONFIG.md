# Configuration

Huffi reads a TOML config file from `$XDG_CONFIG_HOME/huffi/config.toml`
(default `~/.config/huffi/config.toml`), or from any path given with
`--config PATH`. A missing file is fine — every option falls back to a
default. A malformed file is an error so typos don't silently reset your
settings.

Precedence is **command line > config file > default**: `--socket`,
`--data`, and `--config` override the file, which overrides the built-ins.

```
huffi                          # reads ~/.config/huffi/config.toml if present
huffi show --config /etc/huffi.toml
huffi show --socket /custom.sock    # flag wins over [paths].socket
```

## Reference

Sections mirror huffi's module structure: `paths` and `ui` are core, while
everything the engine reads lives under `[engine.*]` (scoring, providers,
external binaries).

```toml
[paths]
# Huffi data folder. History lives at <data_dir>/history.json and each
# provider gets its own <data_dir>/providers/<provider id>/ folder.
# Default: $XDG_DATA_HOME/huffi (falls back to ~/.local/share/huffi).
# data_dir = "/home/me/.local/share/huffi"

# Control socket. Default: $XDG_RUNTIME_DIR/huffi.sock (falls back to /tmp).
# socket = "/run/user/1000/huffi.sock"

[ui]
# Overlay panel dimensions in pixels.
width     = 600
height    = 400
# Results shown per page.
page_size = 10
# Entry icon size in pixels.
icon_size = 24
# Theme name. Four ship in the binary: "default" (neutral greys),
# "catppuccin-mocha-mauve", "nord" and "tokyo-night-storm" — those three take their
# colours from the palettes of the same name; the layout is huffi's. A theme of your
# own lives in $XDG_CONFIG_HOME/huffi/themes/<name>/ and layers over whichever builtin
# theme you name, file by file.
# theme = "default"

[engine.scoring]
# Weight of a manual boost relative to a normal launch.
boost_weight     = 10.0
# Synthetic launch samples a boost counts as toward confidence. Boosts push
# ranking hard (boost_weight) without counting as that many normal launches
# of evidence.
boost_samples    = 5
# History half-life in days (exponential decay).
half_life_days   = 14.0
# Confidence smoothing constant k in n / (n + k). How much evidence a
# prefix needs before history is trusted over text score.
confidence_k     = 3.0
# Base score for results shown while the query is empty.
empty_query_score = 0.8
# Mild bonus (in fuzzy-score points) for a match whose field is close to the
# query length. Loses one point per character the field is longer than the
# query, and is added to the raw fuzzy score before weighting.
# 0 disables the preference.
short_field_bonus = 6.0
# Split the query on whitespace and require every word to match, instead of
# treating the whole query as one fuzzy needle. `\ ` escapes a space. With
# this on, each word may also use nucleo's operators: ^prefix, 'substring,
# postfix$, ^exact$ and !negation. Off by default.
# split_query_words = false

[engine.provider]
# Prefixes that own a query outright. When the resolved global prefix of a
# query is one of these, only providers that declare that prefix are queried —
# every other provider is skipped for that keystroke, including providers with
# no prefixes of their own (the desktop entries behind an unprefixed query).
# Exclusivity is judged against the *resolved* prefix (the longest one the
# input starts with), so listing "=" leaves `==` queries shared. Empty (the
# default) means every enabled provider shares every query.
# The built-in `\` provider-listing prefix is always exclusive, and `\<id> `
# targets one provider by id regardless of this list.
# exclusive_prefixes = ["=", "!", ":"]
# The delimiter that introduces a provider target: `\<id> ` scopes the query
# to the provider with id <id>, and a bare delimiter (or a partial one) lists
# the providers. Defaults to `\`. Must not be empty; an empty value falls back
# to the default.
# target_prefix = "\\"

# Every built-in provider also accepts the same four overrides under its own
# [engine.provider.builtin.<id>] table:
#
#   name        = "..."    display name in the UI; defaults to the provider id,
#                          e.g. set "Applications" for the desktop provider
#   enabled     = true     set false to skip the provider entirely
#   prefixes    = []       trigger prefixes; empty means always active
#   prefix_only = false    query the provider only while the input starts with
#                          one of its prefixes
#
# A provider with prefixes but prefix_only = false still answers every query;
# its prefixes then only mark a scope. Provider-specific settings live under
# the nested `.extra` table, which is passed through verbatim. The sections
# below show each provider's trigger and its own `.extra` keys.

[engine.provider.builtin.desktop]
# Always active: reads `.desktop` files and also answers the unprefixed query.

[engine.provider.builtin.desktop.extra]
# Fuzzy-match field weights for the desktop-entry provider.
weight_name         = 1.0
weight_keyword      = 0.8
weight_generic_name = 0.7
weight_comment      = 0.5

[engine.provider.builtin.nix]
# Trigger prefix `!`: `!firefox` runs `nix run nixpkgs#firefox`.

[engine.provider.builtin.nix.extra]
# Fuzzy-match field weights for the nix run provider. The package description
# is always shown as the subtitle; it is *not* fuzzy-matched against unless
# weight_desc is set above 0 (matching the description costs scoring time).
weight_attr         = 1.0
weight_pname        = 0.9
weight_desc         = 0.0
# Regenerate the cached nixpkgs index once it is this old (seconds).
# Default: 7 days.
cache_max_age_secs  = 604800

[engine.provider.builtin.runner]
# Trigger prefix `>`: `>cargo test` runs `cargo test` in the terminal.

[engine.provider.builtin.runner.extra]
# Shell history files to suggest from, in order (later files win when the
# same command appears in several). Default: $HISTFILE, ~/.bash_history and
# ~/.zsh_history, whichever exist.
# history_files = ["/home/user/.zsh_history"]
# Keep only the newest N distinct history commands; 0 = unlimited. Applied
# once at startup, never per query. Default: 5000.
max_history_lines  = 5000

[engine.provider.builtin.cliphist]
# Trigger prefix `|`: `|text` searches clipboard history; selecting an entry
# copies it back to the clipboard. Needs the `cliphist` binary in PATH.

[engine.provider.builtin.cliphist.extra]
# Keep only the `max_entries` most recent clipboard entries; 0 = unlimited.
# Applied per query. Default: 1000.
max_entries = 1000

[engine.provider.builtin.unicode]
# Trigger prefix `:`: `:smile` copies 😄.

[engine.provider.builtin.unicode.extra]
# Fuzzy-match field weights for the Unicode provider: one field for the name
# (the CLDR name of an emoji, the Unicode name of any other character), one
# per shortcode, and one for the code point's hex digits. Emoji rows are titled
# by their primary shortcode; the CLDR name remains a match field.
weight_name         = 1.0
weight_shortcode    = 1.3
weight_codepoint    = 0.6

[engine.provider.builtin.nerdfont]
# Nerd Font icon search. Default trigger is `%` (prefix-only). Searches the
# full checked-in Nerd Fonts v3 glyph map by icon name or code point and
# copies the selected glyph to the clipboard.
enabled = true
prefixes = ["%"]
prefix_only = true

[engine.provider.builtin.files]
# Trigger prefix `/` opens the live directory browser. Because `/` also starts
# every path, everything before the last `/` is an extended prefix — a path,
# local to the provider. `/etc/ho` offers `/etc` itself plus its direct
# children, filtered to `ho`, and a trailing `/` (`/etc/`) offers `/etc` with
# no filter. Each directory and file is an entry: Tab descends into a
# directory (or completes a file's path) and Enter opens a terminal in a
# directory or hands a file to `open_command`.
#
# The live listing only exists while `/` (or a `\files ` target) owns the
# query. Remembered paths answer every query by default, so `hosts` without a
# prefix can still offer a previously used `/etc/hosts`. Set the generic
# `prefix_only = true` override to keep every files entry behind `/`.

[engine.provider.builtin.files.extra]
# Directory a bare `/` lists, and the base every typed path is relative to.
# Default: "/", which makes the text under the prefix a literal absolute path.
root            = "/"
# Offer a `..` entry that walks to the parent directory.
show_parent     = true
# Include dotfiles in the listing.
show_hidden     = true
# Command handing a file entry to the desktop environment's default app.
open_command    = "xdg-open"
# Symbol separating a path from an opener suffix. Typing `/etc/ho @code`
# lists `/etc` filtered to `ho` and adds a `code` variant for every listed
# path the opener applies to; suffixed history entries also show without the
# symbol, so a used opener is one keystroke away. An empty string turns the
# feature off. Default: "@".
suffix          = "@"
# Fuzzy-match weights: one field for an entry's full path, one for its name.
weight_name     = 0.3
weight_path     = 1.0
# Rebuild entries from the paths in the usage history, so a file or directory
# you opened or completed with Tab before is offered again even when it is not
# in the current listing. The lookup is unscoped by the typed query: a path
# remembered under any prefix is reconstructed and then filtered by normal
# fuzzy matching. These entries are available without `/`; the live listing
# remains prefix-only.
history_entries = true

# Extra "open with" programs. Each listed path gets a suffixed variant per
# applicable opener. `name` is the suffix text and the opener's identity in
# entry ids and history keys; it defaults to the basename of `command[0]`.
# The target path is appended as the last command item. `targets` lists what
# the opener applies to; empty means every file:
#   "rs", "toml"      file extensions (case-insensitive, dot optional)
#   "*"               every file
#   "*/*"             every file (media-range form of "*")
#   "inode/directory" every directory
#   "inode/*"         every directory (media-range wildcard)
#   "text/*"          files whose extension guesses a text/… MIME type
#   "application/pdf" files whose extension guesses that exact MIME type
# Targets mix freely, e.g. ["text/*", "inode/directory"] for text files plus
# all directories. MIME types are guessed from the extension only (no content
# sniffing); unknown extensions count as application/octet-stream. The "*"
# forms are media-range-style matching syntax, not registered MIME types.
#
# A variant's icon defaults to `application-x-executable`. Set `icon` to a
# freedesktop icon theme name, or `icon_path` to an explicit PNG/SVG file;
# `icon_path` wins when both are set.
#
# [[engine.provider.builtin.files.extra.openers]]
# name    = "code"
# command = ["code", "--goto"]
# targets = ["rs", "toml"]
# icon    = "vscode"

# [[engine.provider.builtin.files.extra.openers]]
# name    = "files"
# command = ["thunar"]
# targets = ["inode/directory"]
# icon    = "system-file-manager"

[engine.provider.builtin.ai]
# Trigger prefix `?`: type a prompt under it and press Enter to submit. The
# submit entry's action appends `trigger_suffix` to the query; once the query
# ends with the suffix the provider makes a (blocking) OpenAI-compatible
# /chat/completions request and shows the answer. Selecting the answer copies
# its full text to the clipboard. Defaults to a local Ollama server. At
# startup the provider checks the server is reachable and, when it lists its
# models, that `model` below exists; otherwise it is disabled with a reason.

[engine.provider.builtin.ai.extra]
# Suffix appended to the query to trigger the request. Default: "?".
trigger_suffix = "?"
# OpenAI-compatible API root; `/chat/completions` is appended. Defaults to
# Ollama; point at any other OpenAI-compatible server as needed.
base_url       = "http://localhost:11434/v1"
# Bearer token sent when non-empty. Ollama ignores it, so it may be left out.
# Set it for servers that require authentication.
# api_key      = "sk-..."
# Model name sent in the request. Must be one the server offers; a `:tag`
# is optional (`translategemma` matches `translategemma:latest`).
model          = "translategemma"
# System message steering the answer.
system_prompt  = "Answer as briefly as possible, in a single line."
temperature    = 0.7
# Optional `max_tokens` cap; omit (or set to null) to leave it off.
max_tokens     = 256
# Whole-request timeout, in seconds.
timeout_secs   = 30

[engine.provider.builtin.home-assistant]
# Trigger prefix `#`: type `#kitchen` to search Home Assistant entities. Every
# entity from `get_states` becomes an entry (friendly name and entity id are
# fuzzy-matched). Entries are prefixed with a Nerd Font icon (from the entity
# `mdi:*` icon when available, otherwise a domain fallback). Selecting a
# toggleable entity (light, switch, fan, etc.) calls `homeassistant.toggle`;
# other entities copy their entity id. A background websocket connection
# subscribes to `state_changed` events and reconnects with backoff. Without a
# token the provider is disabled with a config error at startup.

[engine.provider.builtin.home-assistant.extra]
# Long-lived access token. Required; never printed in log messages. Use either
# `token` or `token_file`, not both.
# token      = "eyJ..."
# Or keep the token out of config.toml: a file containing only the token.
# Its contents are trimmed (a trailing newline is fine) and `~/` is expanded.
# token_file = "~/.config/huffi/home-assistant.token"
# Home Assistant base URL. `http://` becomes `ws://`, `https://` becomes
# `wss://`, and `/api/websocket` is appended automatically. Subpaths are kept.
# Default: http://localhost:8123.
# url        = "https://home.example"
# Time budget for each step of the auth/get_states handshake, in seconds.
timeout_secs = 5

[engine.provider.builtin.actions]
# The actions provider ships always active with no prefix, so configured
# actions compete in every query like applications do, ranked by usage. Gate
# them behind a prefix instead by setting `prefixes` and `prefix_only` here.

[engine.provider.builtin.actions.extra]
# Fuzzy-match field weights: one field per entry title, one per keyword.
weight_title   = 1.0
weight_keyword = 0.8

# Static entries, one table each, in config order. Each entry needs a title
# and exactly one of exec, terminal_exec, clipboard. id defaults to a slug of
# the title ("Open project huffi" → "open-project-huffi") and the history key
# is actions-<id>; set id explicitly if you plan to retitle entries, since a
# new title starts the history over.
#
# Optional per entry:
#   subtitle, comment, icon (theme name), icon_path (file)  — display
#   keywords                        — fuzzy-matched alongside the title
#   details = { key = "value" }     — named detail widgets for the row;
#                                     keys match [a-z0-9-]+, values are
#                                     strings (quote numbers); a theme shows
#                                     them only if its template declares the
#                                     matching detail-<key> widget
#   variant = "info"                — row layout: picks a theme template
#                                     (falling back when the theme ships
#                                     none) and adds variant-<name> CSS
#                                     classes; must match [a-z0-9-]+
#   set_query = "..."               — Tab suggestion replacing the query, or
#   set_query_keeping_prefix = "…"  — one under the active prefix (exactly
#                                     one of the two)
#   cwd = "..."                     — directory the command runs in;
#                                     overrides [engine.external].working_dir
#                                     for this entry, `~/` expands against
#                                     $HOME (exec / terminal_exec only)
#   history = false                 — keep this row out of the history model
#                                     (default true)
#   history_key = "..."             — override the derived actions-<id>;
#                                     conflicts with history = false
[[engine.provider.builtin.actions.extra.entries]]
title    = "Suspend"
subtitle = "Power"
icon     = "system-lock-screen"
keywords = ["sleep", "shutdown"]   # matched alongside the title
details  = { manager = "systemd" } # shown by a theme with detail-manager
exec     = ["systemctl", "suspend"]

[[engine.provider.builtin.actions.extra.entries]]
title         = "Htop"
comment       = "Interactive process viewer"
terminal_exec = ["htop"]

[[engine.provider.builtin.actions.extra.entries]]
title     = "Copy today's date"
icon_path = "/home/me/.local/share/icons/calendar.svg"
clipboard = "2026-10-06"

[engine.external]
# For `Terminal=true` desktop entries: the argv items to prepend to the
# entry's command — the terminal binary plus whatever flags it expects before
# a command. Terminals differ here: kitty/gnome-terminal use ["kitty", "--"],
# alacritty/xterm use ["alacritty", "-e"], foot takes none. The final argv
# is `terminal… <entry command>…`.
terminal = ["kitty", "--"]
# Same, for entries that should keep the terminal open after the command
# exits (the runner provider's `>` commands). Set this whenever you change
# `terminal`: kitty/konsole stay open with ["kitty", "--hold", "--"], and a
# terminal without a hold flag can be pointed at a wrapper script.
terminal_hold = ["kitty", "--hold", "--"]
# Clipboard tool used by the calculator and meta providers.
clipboard = "wl-copy"
# Working directory for spawned actions when the entry has none of its own
# (a desktop file's `Path=`, or a provider's `.cwd()`). Unset by default,
# which means the user's home directory; a leading `~/` expands.
# working_dir = "~/src"
```

## Nix (Home Manager)

The Home Manager module can write the config file for you. Both a raw file
and declarative settings are supported:

```nix
{ inputs, ... }:
{
  imports = [ inputs.huffi.homeManagerModules.huffi ];

  programs.huffi = {
    enable = true;
    settings = {
      ui.width = 700;
      ui.page_size = 15;
      paths.data_dir = "/home/me/.local/share/huffi";
      engine.scoring.boost_weight = 4.0;
      engine.provider.builtin.desktop.extra.weight_comment = 0.9;
      engine.provider.builtin.nix.extra.weight_desc = 0.6;
      engine.external.terminal = [ "foot", "--" ];
      engine.external.terminal_hold = [ "foot", "--hold", "--" ];
    };
    # …or point at a checked-in file instead:
    # configFile = ./huffi.toml;
  };
}
```

The file is installed to `~/.config/huffi/config.toml`.

## Other configuration

- **Themes** — a theme is a directory of one stylesheet and GTK Builder row
  templates, layered over `default` file by file, and selected with
  `[ui] theme = "<name>"` (default: `default`). Four ship in the binary:
  `default`, `catppuccin-mocha-mauve`, `nord` and `tokyo-night-storm`. Your own
  live in `$XDG_CONFIG_HOME/huffi/themes/<name>/`; the reference for their
  contents, the row-template resolution order, the widget ids a template may
  declare, and the classes rows carry is **[`THEMING.md`](THEMING.md)**.
- The `--data` and `--socket` flags still override the corresponding
  `[paths]` entries per invocation; the config file only supplies the
  defaults the flags would otherwise use.
