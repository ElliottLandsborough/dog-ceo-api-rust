# Breed classifier

Flags images that may be in the wrong breed folder, or may not show a dog at
all, so you can review them by hand.

It checks the images in `tempimages/` (the clone made by `make fetch-images`)
with two models, one after the other, via open_clip:

- **SigLIP**: Google's `ViT-SO400M-14-SigLIP-384` (`webli` weights). The more accurate one.
- **CLIP**: `ViT-L-14` (`datacomp_xl_s13b_b90k` weights). About 3x faster, and makes different mistakes.

An image either model flags goes in the report. One that both flag is the most
likely to really be wrong. Each image is compared against every breed's name,
so new breed folders are picked up automatically. Everything runs locally:
nothing is sent to any online service.

The classifier lives in [tools/breed-check/](tools/breed-check/). All commands
below are run from the repo root.

## Setup (once)

```sh
make fetch-images        # clone the images into tempimages/, if not done already
```

--OR--

```sh
make refresh-images      # Force a new clone of the images into tempimages/ 
```

And then set up the venv:

```sh
make breed-check-setup   # Python 3.12 venv in tools/breed-check/.venv (torch has no wheels for very new Pythons yet)
```

The first run downloads the model weights (about 3.5 GB + 1.7 GB, cached by Hugging Face).

## 1. Check the images

```sh
make breed-check                                          # every folder, both models (~2.5 hours on an M-series Mac)
make breed-check BREED_CHECK_ARGS="--breeds pug beagle"   # just some folders
make breed-check BREED_CHECK_ARGS="--models clip"         # just one model
```

How to run and keep the machine from going to sleep:

```sh
HF_TOKEN=hf_abcde... caffeinate -is make breed-check
```

The scripts find `tempimages/` from their own location, so running them
directly from any folder works too:
`tools/breed-check/.venv/bin/python tools/breed-check/check_breeds.py`.
Pass `--images DIR` to check another folder of breed folders.

This writes to `tools/breed-check/output/`:

- `results-siglip.csv` and `results-clip.csv`: every image with that model's top 5 guesses
- `report.html`: only the images at least one model flagged

All three are overwritten on each run, so rename them first if you want to keep them.

Image embeddings are cached in `tools/breed-check/output/`, one file per model,
and matched by file contents. A rerun only processes new or changed images,
even after `make refresh-images` re-clones everything, so trying other
thresholds takes seconds:

| Option | Default | Effect |
| --- | --- | --- |
| `--top-k` | 3 | Flag an image when its folder's breed is not in the model's top K guesses. Raise it for fewer flags. |
| `--min-conf` | 0.25 | Only flag when the top guess has at least this probability. Raise it for fewer flags. |
| `--non-dog-conf` | 0.5 | Flag "not a dog?" when the non-dog labels (person, cat, object…) add up to this much. |

Pass them with `BREED_CHECK_ARGS`, e.g. `make breed-check BREED_CHECK_ARGS="--top-k 5"`.

## 2. Review

Open `tools/breed-check/output/report.html` in a browser. Images both models
flagged come first, then those only one model flagged; within each, the most
confident disagreement is at the top. **Flagged by** narrows the list to
images both models agree on, or to one model's flags only.

For each image you see:

- a line per model: flagged or "looks right", and the probability and rank it gave the current folder
- one table of every breed either model guessed, with a column per model. The
  bold cell is that model's top guess, and `–` means the breed was not in that model's top 5.
- reference photos from the current folder and from the suggested breed

Keys: `K` keep · `D` delete · `M` move to the selected breed · `←`/`→` navigate · `U` undo.

Your decisions are saved in the browser as you go. When you're finished,
click **Export decisions.json**. **Import…** loads a file you exported
earlier.

## 3. Apply

```sh
tools/breed-check/.venv/bin/python tools/breed-check/apply_decisions.py ~/Downloads/decisions.json           # dry run
tools/breed-check/.venv/bin/python tools/breed-check/apply_decisions.py ~/Downloads/decisions.json --apply   # move / delete
```

This moves and deletes files in `tempimages/`. If `tempimages/` is a git
checkout it uses `git mv` / `git rm` so you can review with `git status`.
`make fetch-images` removes `.git`, so normally the files are changed directly,
and the next `make refresh-images` re-clones them and undoes the changes.
To keep them, make the same changes upstream in dog-api-images.

## Tuning

- `--models siglip` or `--models clip` runs one model (CLIP alone takes ~30 min for everything).
  The models and their weights are listed in `MODELS` at the top of
  [tools/breed-check/check_breeds.py](tools/breed-check/check_breeds.py).
  `--top-k`, `--min-conf` and `--non-dog-conf` apply to both models. SigLIP's
  probabilities are sharper, so the same `--min-conf` flags fewer images with CLIP.
- [tools/breed-check/breeds.py](tools/breed-check/breeds.py) maps folder names
  to the breed names the model sees (e.g. `spaniel-japanese` → "Japanese Chin").
  If one breed is flagged far more often than the rest, its name there is the
  first thing to check.
- `EQUIVALENT_GROUPS` in the same file lists folders that hold the same breed
  (`bulldog-boston`/`terrier-boston`, `corgi`/`pembroke`, …) or breeds a photo
  can't tell apart (poodle sizes). Guesses within a group are not flagged.
- `mix` only gets the "not a dog?" check.
- Expect false positives: dogs that are small in the frame, puppies, and
  close lookalikes (foxhound/beagle, the Belgian shepherds). Rare breeds
  that CLIP knows little about (e.g. the Indian breeds) will be noisier.
