# Breed check

Flags images that may be in the wrong breed folder, or may not show a dog at
all, so you can review them by hand.

It uses Google's SigLIP model (`ViT-SO400M-14-SigLIP-384`, `webli` weights,
via open_clip) and runs locally. Each image is compared against every
breed's name, so new breed folders are picked up automatically. Nothing is
sent to any online service.

## Setup (once)

```sh
cd tools/breed-check
python3.12 -m venv .venv          # torch has no wheels for very new Pythons yet
.venv/bin/pip install -r requirements.txt
```

The first run downloads the model weights (about 3.5 GB, cached by Hugging Face).

## 1. Check the images

```sh
.venv/bin/python check_breeds.py                       # every folder (~2 hours on an M-series Mac)
.venv/bin/python check_breeds.py --breeds pug beagle   # just some folders
```

This writes `output/results.csv` (every image with the model's top 5 guesses)
and `output/report.html` (only the flagged images). Both are overwritten on
each run, so rename them first if you want to keep them.

Image embeddings are cached in `output/`. A rerun only processes new or
changed images, so trying other thresholds takes seconds:

| Option | Default | Effect |
| --- | --- | --- |
| `--top-k` | 3 | Flag an image when its folder's breed is not in the model's top K guesses. Raise it for fewer flags. |
| `--min-conf` | 0.25 | Only flag when the top guess has at least this probability. Raise it for fewer flags. |
| `--non-dog-conf` | 0.5 | Flag "not a dog?" when the non-dog labels (person, cat, object…) add up to this much. |

## 2. Review

Open `output/report.html` in a browser. The flagged images come first,
the most suspicious at the top. Each one shows the model's guesses, plus
reference photos from the current folder and from the suggested breed.

Keys: `K` keep · `D` delete · `M` move to the selected breed · `←`/`→` navigate · `U` undo.

Your decisions are saved in the browser as you go. When you're finished,
click **Export decisions.json**. **Import…** loads a file you exported
earlier.

## 3. Apply

```sh
.venv/bin/python apply_decisions.py ~/Downloads/decisions.json           # dry run
.venv/bin/python apply_decisions.py ~/Downloads/decisions.json --apply   # git mv / git rm
```

Check the staged changes with `git status`, then commit.

## Tuning

- Faster, less accurate model (~30 min for everything): add
  `--model ViT-L-14 --pretrained datacomp_xl_s13b_b90k`. Each model has its
  own embedding cache in `output/`, so switching back and forth doesn't redo work.
- `breeds.py` maps folder names to the breed names the model sees (e.g.
  `spaniel-japanese` → "Japanese Chin"). If one breed is flagged far more
  often than the rest, its name there is the first thing to check.
- `EQUIVALENT_GROUPS` lists folders that hold the same breed
  (`bulldog-boston`/`terrier-boston`, `corgi`/`pembroke`, …) or breeds a photo
  can't tell apart (poodle sizes). Guesses within a group are not flagged.
- `mix` only gets the "not a dog?" check.
- Expect false positives: dogs that are small in the frame, puppies, and
  close lookalikes (foxhound/beagle, the Belgian shepherds). Rare breeds
  that CLIP knows little about (e.g. the Indian breeds) will be noisier.
