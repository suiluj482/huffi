# Algorithm

## Motivating analogy

Huffman coding assigns short codes to frequent symbols and long codes to rare
ones, and it's provably optimal: expected code length equals the entropy of
the source. Swap "bits" for "keystrokes" and "symbol" for "app," and that's
exactly the property we want — frequent apps should need only a character or
two, rare ones need more. The name `huffi` is a nod to this: not because
we're literally building a Huffman tree
(our codes should fuzzy match the applications), but
because the target *shape* of the system — short identifiers for frequent
targets, emerging adaptively from a live, non-stationary frequency
distribution — is the same problem adaptive Huffman coding solves in a
different domain.

## Architecture overview

Three things happen on every keystroke:

1. **Fuzzy match** every candidate app against the typed query → `text_score`
2. **Look up history** for the *exact* typed string in a prefix trie → `history_score` + `confidence`
3. **Blend** the two into a final ranking
4. **Drop** results whose final score is zero

Nothing is filtered during scoring. Every entry gets a score — a non-match
simply gets a zero text score — and the blend decides whether history lifts it
above zero. Only then are zero-scored entries removed. This is one continuous
scoring function, not filter-then-sort, and it is what lets a boost at an
arbitrary prefix act as an alias: boosting `zzz` on an app whose name has no `z`
still makes it appear when `zzz` is typed, because its history lifts its final
score above zero.

## The prefix trie

Every node in the trie corresponds to a string the user has typed (or a
prefix of one). Each node stores, per app, a decayed score:

```
Node("fi")
  ├── Firefox:      { score: 12.4, last_update: t0 }
  ├── Finder:        { score: 3.1,  last_update: t1 }
  └── FirmwareTool:   { score: 0.2,  last_update: t2 }
```

The root node (`""`) is the degenerate case: pure global frequency, no
conditioning on typed text. This is what a launcher like rofi gives you
today — huffi treats it as the *least* informative node, not the primary
signal. The root also doubles as an unscoped **key index** for providers
that reconstruct entries from history (the files provider): because every
recorded use fans out to the empty prefix, its keys say *what has ever been
used*. Enter and accepting a `Tab` suggestion are both recorded as uses.
That projection carries no scores and never feeds ranking; ranking keeps
using the scoped node for the exact typed string.

### Fan-out on write

When you type `fire` and launch Firefox — or accept its `Tab` suggestion —
**every prefix** of what you typed gets updated, not just the exact string:

```
"f", "fi", "fir", "fire"  → all get a Firefox score bump
```

This is the mechanism that lets the model learn "fi" without ever being
typed as an exact 2-character query on its own — it accumulates evidence any
time a longer string starting with "fi" resolves to Firefox. If you start
typing "fire" for a while during a period where "fi" is ambiguous, "fi"
quietly catches up in the background, and you can go back to typing less.

### Decay

Scores decay exponentially rather than being stored as raw historical
counts. Instead of keeping a log and resumming on every query, each
`(prefix, app)` pair stores a single running score plus the timestamp of its
last update, and decay is applied lazily:

```
score_new = score_stored * exp(-λ * (t_now - t_last_update)) + 1   // on launch
score_effective = score_stored * exp(-λ * (t_now - t_last_update)) // on query, no launch
```

`λ` is derived from a chosen half-life (e.g. 2 weeks: `λ = ln(2) / 14 days`).
This is the same trick used by frecency implementations like Mozilla's
`moz_inputhistory` and various frecency-based fuzzy finders — O(1) per
update, no background jobs, no unbounded history log.

### One decay pass, two projections

When a query runs, the engine decays every key recorded for the exact
typed string **once**, producing the precomputed `QueryHistory` for the
query, shared by the whole query:

- the *provider view* normalizes each key's decayed score against the
  strongest key for that query, so providers see relative strengths
  (`score`, top key = 1.0) without doing any decay math themselves;
- the *ranking view* (used in the confidence-weighted blend below)
  recomputes the peak and confidence over only the keys that actually
  appear in the result set, so history for keys a provider did not return
  cannot dominate the ranking.

Both projections come from the same decay pass; neither re-reads or
re-decays the store. The precomputed history is reused when a selection
is handled, so a provider's `handle()` sees exactly the history the
matching `query()` saw.

## Confidence-weighted blending

This is the key piece that avoids naive prefix backoff (see "Why not
backoff" below). For a given typed query, the trie node may have little or
no data. Confidence in that node's history score should scale with how much
data it has:

```
confidence = n / (n + k)
combined_score = confidence * history_score + (1 - confidence) * text_score
```

- `n` = number of launches recorded at this *exact* node
- `k` = smoothing constant — how much evidence is needed before history is
  trusted over text relevance. Current choice: `k = 3`.

Behavior at the extremes:

- **Well-trained node** (`n` large, e.g. "f" → Firefox dozens of times):
  confidence → 1, history dominates, text match barely matters.
- **Untrained node** (`n` = 0, e.g. first time typing "fi"): confidence = 0,
  ranking is pure fuzzy text score. This is what lets "fi" surface something
  *other* than Firefox the first time you type it — nothing is borrowed from
  the "f" node's bias.
- **In between:** blend shifts gradually as the exact node accumulates its
  own evidence (via direct typing or fan-out from longer queries).

### Why not backoff to a parent node

An earlier design considered "if there's no data for the exact prefix,
borrow the nearest ancestor's top-ranked result instead" (i.e. classic
n-gram backoff). This is wrong for this use case: it reintroduces exactly the
bias the user typed more characters to escape. If "f" always means Firefox,
backing off to "f"'s top pick when "fi" is untrained just shows Firefox
anyway — defeating the purpose of typing "fi" at all. huffi uses a two-level
fallback instead of an N-level climb: use the exact node if it has data, else
fall through straight to the neutral text-score-only floor.

## Fuzzy text scoring

`text_score` is computed via the [`nucleo`](https://github.com/helix-editor/nucleo)
crate (the matcher built for the Helix editor), which implements fzf-style
consecutive-character and word-boundary bonus scoring with gap penalties.

nucleo's gap penalties already give a soft preference to matches with fewer
gaps. It does not, however, reward a shorter match field: once a match is
found, trailing text is largely irrelevant to the score. Each field is
therefore scored on its own: a small length bonus (`short_field_bonus`,
default 6 points) is added to its nucleo score, and the sum is multiplied by
the field's weight. The entry then takes the maximum across its fields rather
than a weighted average, so a non-matching field cannot dilute a strong match —
for example, nixpkgs' `dig` attribute has the pname `bind`, and the
non-matching pname must not hide the exact attrpath match. The bonus is full
when the field is no longer than the query, loses one point per character it
exceeds the query, and is zero once it is longer by that many characters. It is
part of the fuzzy score, so the field's weight applies to it as well.
Zero-weight fields are skipped. The rule applies to
[`Rank::MatchFields`](../src/engine/provider/mod.rs) entries only, before the
global fuzzy-score normalization, so provider-supplied `Rank::Score` entries
are unaffected.

By default the whole query is one fuzzy needle, spaces included. With
`split_query_words = true`, the query is parsed into separate words which are
all required to match (`Pattern::parse`): their scores are summed, and
nucleo's operators become available — `^prefix`, `'substring`, `postfix$`,
`^exact$` and `!negation` (a negated fuzzy atom behaves as a negated
substring). `\ ` escapes a space so it stays inside one word. This is opt-in
because it changes multi-word query semantics: a query with two words no
longer has to appear as one contiguous fuzzy match.

## Adaptation / migration behavior

If a new app starts overtaking Firefox at the "f" node, no special-cased
"reduce confidence on backoff" rule is needed — decay plus fan-out already
produce the right adaptive behavior:

1. Every launch of the new app updates "f", so "f"'s ranking naturally
   flips once the new app's decayed score exceeds Firefox's.
2. The user starts typing "fi" (or "fire") to reliably get Firefox back.
3. Those events fan out to "fi" independently of what's happening at "f".
4. Once "fi" accumulates enough of its own evidence, confidence rises there
   and it reliably surfaces Firefox on its own — "fi" becomes Firefox's new
   home rather than a temporary workaround.

## Manual intervention: boost and remove

Correcting the model should be possible in the moment a wrong suggestion is
seen, not via a separate tool. Two operations, available on result rows that
carry a history key:

- **Boost** — one-shot, not a repeatable nudge. Modeled as a synthetic launch
  with a large weight (10x a normal launch) applied to *both* the score and
  the sample count `n`, so confidence rises the same way it would from organic
  use, rather than being a special-cased override with different semantics
  from the rest of the model. Like a real launch, it fans out to every prefix
  of the query; the UI can also boost a different typed prefix with the same
  fan-out. Since non-matches are only dropped at the very end, a boost lifts an
  app above zero even where its name does not fuzzy-match: boosting `zzz` makes
  the app an alias for `zzz` (and, through fan-out, its prefixes).
- **Delete** — by default clears the association between the highlighted app
  and *every* prefix bucket holding it, including the empty prefix that acts
  as the global key index. The UI also offers narrower scopes: the exact
  string only, exact plus **broader** prefixes (the shorter strings the query
  starts with), and exact plus **narrower** prefixes (existing buckets that
  start with the query — `firefox` is narrower than `fire`, `browser` is not).
  A "zero boost" variant clears each targeted record's score and sample count
  in place instead of removing it, keeping the key in the global index.

A boost at `fire` followed by a delete of `exact + broader` at `f` therefore
boosts only the middle band (`fi`, `fir`, `fire`) when that is what's wanted.

## Open questions

- Tune `k` (or its KT/Laplace-derived equivalent) against real usage data
  rather than guessing up front.
- Consider logging "top suggestion shown but not selected" as a mild
  negative signal to speed up migration — deferred for v1, only worth
  adding if plain decay+fan-out proves too slow in practice.
- Boost weight (10x) is a guess — untested against how it actually feels
  in practice.

## Rejected design ideas

- **Time-of-day / sequence-based signals** — considered and explicitly
  rejected. The ranking should be predictable from the typed text alone,
  not from context the user can't see or control. Adding implicit context
  would make the model's behavior harder to reason about without clear
  benefit for the core use case.

- **Locking a string against future learning.** Two
different features hide under that name — freezing all future writes vs.
pinning the *displayed* result while still recording organic data
underneath — and the second requires maintaining and reconciling two
parallel beliefs about the same string. Given boost already uses a large
synthetic weight, decay means a boosted result should naturally stay
dominant unless real usage genuinely shifts enough to outweigh it — which
arguably is correct behavior (see the migration scenario above). Locking is
deferred until repeated re-boosting of the same string shows it's actually
needed, rather than built preemptively.