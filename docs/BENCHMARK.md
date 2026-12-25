# Search benchmark

How well and how fast `dikt search` works in 1.0.0, and how to repeat the measurements.

## Accuracy

The test collection is made up: short notes about work and home life in English and Ukrainian.

| Set | Items | Questions | Used for |
|---|---|---|---|
| [`benchmark/tuning.txt`](../benchmark/tuning.txt) | 50 | 100 | Choosing the model, ranking weights and label thresholds |
| [`benchmark/final.txt`](../benchmark/final.txt) | 100 | 200 | The final measurement only |

The two sets share no items or questions. The final set was committed before any weight was
fitted, and was run once after the ranking was frozen (commit `660f954`).

### Results on the final set

| Check | Target | `list --query` | Keyword only | Hybrid | |
|---|---|---|---|---|---|
| Right item in the top 5, all 160 answerable questions | 90% | 35.0% | 48.1% | **91.2%** | met |
| … questions in English (91) | 85% | 44.0% | 52.7% | **93.4%** | met |
| … questions in Ukrainian (69) | 85% | 23.2% | 42.0% | **88.4%** | met |
| Right item first | 70% | 35.0% | 41.2% | **66.9%** | missed |
| Exact ID or title first (15) | 100% | 100% | 100% | **100%** | met |
| Rare-word questions, top 3 (45) | 95% | 91.1% | 100% | **100%** | met |
| Reworded questions, top 5 (100) | keyword + 10 points | 0% | 17.0% | **86.0%** | met |
| "No good match" for questions without an answer (40) | 80% | 100% | 72.5% | **65.0%** | missed |

"Hybrid" is what you get after `dikt index setup`; "keyword only" is search without the model.

### What the misses mean

- **Right item first:** for about one question in four, the right item is in the top five but not
  at the top. Read the first few results, not only the first.
- **No good match:** for about one unanswerable question in three, search shows an unrelated item
  as `related` or `strong`. A label is a hint, so check that a result answers the question.
  The opposite also happens: 21 of the 160 answerable questions (13%) were introduced with
  `No good match`. This is why the closest records are listed even then.
- Very short, general queries ("houseplant care") are harder than whole questions.

The questions and items were written by the same author (an AI agent), and the collection is small.
Expect different numbers on your own records.

### Choice of model

Compared on the tuning set with 30 random splits, everything fitted on one part and measured on
the other:

| Model | Download | Right item first | Top 5 |
|---|---|---|---|
| **multilingual-e5-small** (chosen) | 135 MB | 83% | 94% |
| paraphrase-multilingual-MiniLM-L12-v2 | 135 MB | 83% | 94% |
| multilingual-e5-base | about 300 MB | 91% | 98% |

MiniLM scored the same on these short texts, but it was trained on texts of up to 128 tokens,
while e5-small reads 512, which long sections need. e5-base is better, but the download is more than
twice as large and it took about 1.5 times as long on these texts.

## Speed

Release build, 5,000 items of about 50 words, Intel Core i7-8750H (6 cores, 12 threads), no GPU.
Measured with 1.0.0, which used all 12 threads. Since 1.0.1 the default is half of them: a build of 50
long parts took 2.1 s instead of 1.9 s, with a third less processor time.

| Action | Target | Measured |
|---|---|---|
| Keyword search | 0.5 s | 0.09 s |
| Hybrid search | 1.5 s | 0.24 s |
| Search right after one item changed | 2 s | under 0.9 s |
| Full keyword index build | 5 s | 0.25 s |
| First semantic build, 5,000 items | 6 min | 1 min 42 s |
| First semantic build, 500 items | 45 s | 9.5 s |

The index takes about 4 KB per item, and a search uses about 190 MB of memory.

## Repeat it

```sh
cargo run --release -- --root PATH/TO/ANY/dikt index setup      # once, for the model
cargo run --release --example benchmark -- benchmark/final.txt
```

Add `--misses` to list the questions whose item was not in the top five. The comment at the top of
[`examples/benchmark.rs`](../examples/benchmark.rs) explains how to fit the weights again. If you
do, measure with new questions: a final set that influenced a decision is no longer a fair test.
