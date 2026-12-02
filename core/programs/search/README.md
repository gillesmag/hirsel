# Lexical search

`search@1/search` ranks the rows of a `store` table by BM25. This is form B
of a search index (STORE-SPEC §1.2 "Search form B"): a store aggregate of
statistics on the table, and a store projector that folds the table's rows
into generations of block postings, which a query reads document at a time
with block-max bounds.

## Declaring

Call `search.declare(mut d, mut t, name, stop_words, terms)` between
`store.declare_table` and `store.finish`. `terms` is a described function
`fn(K, V) -> Result[search.Terms, Capacity]`, normally

```hirsel
type Doc: codec + send { body: String }

fn stop_words() -> List[String] {
    let mut words: List[String] = list.new()
    list.push(mut words, "the")
    words
}

fn body_terms(_id: u64, doc: Doc) -> Result[search.Terms, Capacity] {
    Ok(search.analyze(search.tokenizer(stop_words()), doc.body))
}
```

Its analyzer must use the same `stop_words` that `declare` receives, because
`query` tokenizes query text with them.

`declare` puts these records on the table:

- `name.stats`, an aggregate with one group for the corpus and one per
  term. The corpus group counts the rows and sums their token counts; a
  term's group counts the rows that hold it, its document frequency. It
  changes in the same transaction as the row. The store records the
  revision of `terms`, so a changed analyzer, row codec or default rebuilds
  it at the next `Migrate`.
- `name`, a projector over the table, with `name.mentions` recording each generation's row analyses and delete masks. Its Store posting index `name.postings` groups member keys by generation and term. For integer keys it packs up to 64 keys under one base. `name.headers` stores the last key, count and scoring frontier at each base. `name.ceilings` stores, per generation and term, the Pareto frontier of its blocks' frontiers: the few (tf, least token count) pairs that no other pair beats on both. `name.scores` stores each member's term frequency and token count in key order, one bitpacked entry per block (about 1.7 bytes a posting on prose, against 16 for raw words). A query reads the header before deciding whether it needs that block's keys and scores.

The application or the runner's head steps the projector with
`store.project_step(mut db, name, limits)` (STORE-SPEC §1.14 "Driving").
Rows written since its last published generation are its tail, which a
query scores from the rows themselves, so a query always sees every row its
transaction sees, its own writes included. `search.rebuild(mut db, s)`
rebuilds the statistics and requests a rebuild of the generations;
`store.index_build_step` finishes the statistics. `statistics(s)` returns
the store's aggregate handle.

## Tokenizer

The analyzer segments Unicode scalars using a lexical subset of the Unicode
18.0 UAX #29 word boundary rules. It joins letters and decimal numbers,
consecutive Katakana, and runs bridged by ExtendNumLet characters such as
underscore. Word_Break mid-letter and mid-number punctuation joins compatible
neighbors. A single quote can end a Hebrew word, and double quotes can bridge
Hebrew letters. Extend marks stay in the word and do not affect neighboring
boundaries. Format and ZWJ characters are skipped. Unclassified letters
and decimal digits each form a word, with their following Extend marks.
Other punctuation, emoji, and whitespace separate words. A connector-only
run produces no token. The analyzer does not use dictionary segmentation.

After segmenting, the analyzer applies full default, locale-independent case
folding using mappings C and F in Unicode `CaseFolding.txt`. For example,
`Straße` becomes `strasse` and final sigma becomes sigma. It applies no
canonical normalization, accent stripping, or stemming. Each stop-list
entry is segmented and folded the same way, and each resulting word is removed
from both document and query tokens. Pass an empty list to keep every token.
Postings store term frequency. They omit positions.

## Querying

Call `search.query(tx, s, text, k, params, allows)` with a `store.Tx` from
`store.run` or `store.look`, so entry and query bodies can call it. It needs
no `waits`. Only allowed rows rank. To filter on the row's value, fetch the row in `allows` through the
same `tx`. `allows` is asked only for rows that would enter the top `k`, so
it may be asked fewer times than there are matches. The query returns at
most `k` hits, best first. Missing query terms
contribute nothing, and repeated query terms score once.

`search.query_filtered(tx, s, text, k, params, filter, ordinal, allows)` ranks
only the rows a `search.Filter` holds: `Every` row, or `Only(bits)`, the rows
whose `ordinal(key)` is a set bit, as vector@1's prefilter. An ordinal at or
past the bitset's length is not in the filter. Statistics stay those of the
whole corpus. A row outside the filter is never scored or passed to `allows`,
and a posting block with no row in the filter is passed after its keys are
read, without reading its scores.

Each term contributes

```text
log(1 + (N - df + 0.5) / (df + 0.5)) *
tf * (k1 + 1) / (tf + k1 * (1 - b + b * dl / avgdl))
```

`N`, `df` and `avgdl` come from every row the transaction sees, rows with no
terms included. Eligibility changes which rows can rank. It does not change
their scores. Defaults are `k1 = 1.2` and `b = 0.75`. The `bm25` constructor
accepts finite `k1 >= 0` and `0 <= b <= 1`.

Equal scores rank in increasing primary key order, the order of the table's
key codec bytes. One store state therefore gives one result.

While the statistics build, a query answers `NotReady` with their name.
Before the projector first publishes, a query scores every row.

Use `search.query_rarest` when a predicate requires every analyzed term to
occur. A missing term gives an empty result. The least frequent term supplies
the candidates and the BM25 score, with ties between terms resolved by query
order. The caller's predicate still verifies each candidate that can rank.

`search.rank(texts, text, params)` ranks a list of strings without a store. A hit's
key is the string's position.

## Fuzzy and hybrid queries

`search.query_fuzzy(tx, s, text, k, max_edits, prefix_len, max_expansions, params, allows)`
uses Optimal String Alignment distance on the analyzed query and corpus
terms. Insertions, deletions, substitutions and adjacent transpositions
operate on Unicode scalars. Each query token's first `prefix_len` scalars
must match exactly, up to the length of the token. The query accepts up to
two edits and a budget of up to 1,024 distinct expanded terms. Exceeding
the expansion budget returns `TooManyExpansions`. Rows rank first by
their closest matching term, then by BM25 within that distance tier.

`search.rrf(primary, lists, rank_constant)` combines ranked hit lists with
nonnegative finite weights. A key contributes `weight / (rank_constant +
rank)` at its first one-based rank in each list. Equal fused scores rank
by the supplied key codec. Input list order does not affect the result.

`search.hybrid_rrf` takes an existing BM25 ranking and adds a vector ranking
of its first `window` candidates. It fetches the source rows in one
batch and uses the supplied `vector@1` extractor and metric for exact
scores. Pass the lexical weight first and the vector weight second.

## Snippets

`search.snippet(analyzer, query_text, document_text, max_chars)` returns a
plain-text excerpt of a hit's document that shows why it matched. `query` and
`Hit` carry no snippet: fetch the row and call `snippet` with the analyzer
the index uses, so the stop words and case folding match.

The analyzer tokenizes both texts once. A document word counts when its
folded form is a query term that is not a stop word. Among windows that begin
and end on counted words and span at most `max_chars` Unicode scalars, from
the first word's first scalar to the last word's last, `snippet` picks the
one that covers the most distinct query terms. Ties go to the earliest
window. It slides one window over the counted words, so it is linear in the
document's length. With no counted word, the window starts at the
document's first word.

The snippet runs from the window's first word through the last document word,
stop words included, that ends within `max_chars` scalars of the window's
start. It begins and ends on word boundaries, never inside a word or a UTF-8
sequence, and leading or trailing punctuation outside those words is dropped.
`…` goes before it when a word precedes it and after it when a word follows
it. The ellipses do not count toward `max_chars`. A document with no words
gives the empty string. If the first word alone is longer than `max_chars`,
the snippet is `…`.

The result is plain text: the document's own characters and `…`, with no
markup and no offsets.

## Cost

A write analyzes the old and the new row and changes the groups of the
terms that differ. The corpus group is one row, so every insert, delete and change of
a token count rewrites it, and the store's one writer serializes those
writes. A projector step folds a page of changed rows into a generation,
recording each row's membership and appending its scores at the block base.
A merge writes the newest mention of each key into one generation.

A query reads one group per distinct query term and scores the tail's rows.
Then it reads each live generation's ceiling row for each query term, and
takes the generation's ceiling: per term the greatest contribution over its
frontier, raised by 2^-48 to cover the rounding between a frontier pair and
the pairs it dominates, summed in query order. It visits the generations by
ceiling, highest first, so the `k`-th score rises early; once the heap is
full, a generation whose ceiling is below the `k`-th score, and every one
after it, is passed without reading its headers, postings or scores. In each
generation it visits, it reads the query terms'
postings in windows, each ending at the least last key of the blocks the
terms stand in (block-max, as Lucene's MaxScoreBulkScorer reads it). A
window whose blocks' bounds, summed in query order, cannot reach the `k`-th
score is passed without reading a posting. Otherwise the terms split as
MaxScore splits them: those whose bounds together cannot place a row are
read only at rows the others hold, and only when the row can still enter.
Bounds are exact: a block's bound is the greatest contribution over its
frontier of term frequencies and least token counts, and a bound equal to
the `k`-th score prunes only rows whose keys rank after its key, so pruning
never drops a row that form A would rank. A row that would enter the top
`k` is checked against the tail's keys and every newer generation's
mentions before `allows`.

Each query scores every row in the unprojected tail. Projector steps move those rows into generations that the query can prune.

## Laws

- `snapshot_bm25` checks fixed Python reference scores to an absolute
  tolerance of `1e-9`. It covers exact filtering, ties, a row with no terms,
  duplicate query terms, deletes, overwrites, aborted writes and retained
  snapshots.
- `filtered_top_k` checks every eligibility mask for the six-row fixture and
  every limit from zero to seven against the Python ranking.
- `bm25_histories` runs seeded histories of puts, overwrites with the same
  body, deletes of present and absent rows, rebuilds and build steps. Each
  query runs inside the writing transaction or through a look after it, and
  must equal the model's brute force: every present row tokenized and scored
  with arithmetic written in the test, sorted by score and then key, and cut
  at `k`. The law fails if no query had a tie across the `k` boundary, none
  met a build, or no row had zero terms.
- `snippet_best_window`, `snippet_multibyte`, `snippet_no_match` and
  `snippet_stop_words` check hand-counted snippets: a later window with more
  distinct terms beats an earlier match, scalars rather than bytes bound the
  window across Greek and emoji, an unmatched document gives its head with
  `…`, and stop words never count toward the window.
- `block_max_differential` runs seeded histories over 2,400 rows with a
  skewed vocabulary, so a term spans several blocks, with projector steps
  that stop mid-pass and mid-merge, rebuilds, filters and `k` from 0 to 129.
  Each query, inside the writing transaction or through a look, must equal
  the same brute-force ranking exactly.
- `packed_scores_rank_parity` projects 150 rows that carry their own
  analyses, with term frequencies 1 to 10^6, token counts 1 to 10^9, ties
  and a partial last block for every term, and checks each query against a
  brute-force BM25 over those analyses, scores and key order exactly.
- `ceiling_skips_generations` folds sixteen low-scoring generations and
  then one high-scoring generation, and requires the top five to equal
  brute-force BM25 with zero header, posting and score reads in the
  sixteen low generations.
- `sparse_filter_skips_scores` filters 2,048 projected rows and four tail
  rows to 0.5% of their keys, requires the hits to equal brute-force BM25
  over the filter's rows, and counts exactly one score read per 64-key
  block holding a filtered key.
- `packed_scores_size` projects 4,096 prose rows and requires `name.scores`
  to take at most a quarter of the raw layout's 16 bytes per posting.
