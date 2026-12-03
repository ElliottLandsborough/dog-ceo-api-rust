#!/usr/bin/env python3
"""Check every dog image against its breed folder with three zero-shot models.

Reads the breed folders in <repo>/tempimages (see `make fetch-images`) and runs
each model over them in turn: SigLIP so400m, CLIP ViT-L/14, then PE-Core-L. Writes to the
output folder:
  results-<model>.csv   one row per image per model: folder, top guesses, flag
  report.html           every image any model flagged, with every model's
                        guesses side by side, to review one at a time and
                        export decisions.json for apply_decisions.py

Image embeddings are cached per model and keyed by file contents, so a rerun
(even after `make refresh-images` re-clones the images) only processes new or
changed images, and changing --top-k / --min-conf afterwards is quick.
"""

import argparse
import csv
import gc
import hashlib
import html
import json
import os
import sys
import time
from datetime import datetime
from pathlib import Path

import numpy as np
import open_clip
import torch
from PIL import Image
from torch.utils.data import DataLoader, Dataset

from breeds import NON_DOG_LABELS, SKIP_BREED_CHECK, display_name, group_of

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
DEFAULT_IMAGES = REPO / "tempimages"
IMAGE_EXTS = {".jpg", ".jpeg", ".png", ".webp", ".gif"}
BREED_TEMPLATES = [
    "a photo of a {}, a type of dog.",
    "a close-up photo of a {}, a type of dog.",
    "a photo of my {}.",
]
OTHER_TEMPLATES = ["a photo of {}.", "a close-up photo of {}."]

# Zero-shot image-text models, run in this order. Each was trained on a different
# company's web data and none on Stanford Dogs, so they tend to make different
# mistakes: an image every model flags is the most likely to really be wrong.
# Times are for a full run from scratch on an M-series Mac; reruns use the cache.
MODELS = {
    # Google's SigLIP so400m at 384px, trained on Google's WebLI data. ~2 hours.
    # Its sigmoid-trained probabilities come out sharper than the other two's.
    "siglip": {"label": "SigLIP", "model": "ViT-SO400M-14-SigLIP-384", "pretrained": "webli"},
    # OpenAI's CLIP ViT-L/14 architecture, trained by LAION on DataComp-XL
    # (filtered Common Crawl). The fastest, ~30 min; a little less accurate.
    "clip": {"label": "CLIP", "model": "ViT-L-14", "pretrained": "datacomp_xl_s13b_b90k"},
    # Meta's Perception Encoder, trained on Meta's own curated web data. ~1 hour.
    # The most accurate of the three in a five-breed test (own folder ranked
    # first for 93% of images, against 90-91% for the other two).
    "pe": {"label": "PE", "model": "PE-Core-L-14-336", "pretrained": "meta"},
}


def parse_args():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--images", type=Path, default=DEFAULT_IMAGES,
                   help="folder holding the breed folders (default: <repo>/tempimages)")
    p.add_argument("--out", type=Path, default=HERE / "output", help="where results and cache go")
    p.add_argument("--breeds", nargs="*", help="only check these folders (default: all)")
    p.add_argument("--models", nargs="+", choices=list(MODELS), default=list(MODELS),
                   help="models to run (default: all of them)")
    p.add_argument("--top-k", type=int, default=3,
                   help="flag an image when its folder's breed is not among the model's top K guesses")
    p.add_argument("--min-conf", type=float, default=0.25,
                   help="...and the model's top guess has at least this probability")
    p.add_argument("--non-dog-conf", type=float, default=0.5,
                   help="flag as 'not a dog?' when non-dog labels together reach this probability")
    p.add_argument("--batch-size", type=int, default=16)
    p.add_argument("--workers", type=int, default=4)
    p.add_argument("--device", default=None, help="cuda, mps or cpu (default: best available)")
    return p.parse_args()


def breed_dirs(root: Path):
    return sorted(d.name for d in root.iterdir() if d.is_dir() and not d.name.startswith("."))


def find_images(root: Path, only):
    folders = breed_dirs(root)
    if only:
        missing = set(only) - set(folders)
        if missing:
            sys.exit(f"Unknown folder(s): {', '.join(sorted(missing))}")
        folders = [f for f in folders if f in only]
    images = []
    for f in folders:
        for p in sorted((root / f).iterdir()):
            if p.is_file() and p.suffix.lower() in IMAGE_EXTS:
                images.append(f"{f}/{p.name}")
    return images


def all_breed_folders(root: Path):
    """Every breed folder that has images: the label set is always the full list,
    even when --breeds narrows which images get checked."""
    return [
        f for f in breed_dirs(root)
        if f not in SKIP_BREED_CHECK and any(p.suffix.lower() in IMAGE_EXTS for p in (root / f).iterdir())
    ]


class ImageSet(Dataset):
    def __init__(self, root, paths, preprocess):
        self.root, self.paths, self.preprocess = root, paths, preprocess
        # Placeholder for unreadable files, shaped like a real input (224px, 384px, ... per model).
        self.blank = preprocess(Image.new("RGB", (64, 64)))

    def __len__(self):
        return len(self.paths)

    def __getitem__(self, i):
        try:
            with Image.open(self.root / self.paths[i]) as im:
                return self.preprocess(im.convert("RGB")), True
        except Exception:
            return torch.zeros_like(self.blank), False


def content_hash(path: Path):
    """Cache key for an image. Contents, not mtime: a fresh clone gives every file a new mtime."""
    return hashlib.blake2b(path.read_bytes(), digest_size=16).hexdigest()


def load_cache(path):
    if not path.exists():
        return {}
    d = np.load(path, allow_pickle=False)
    return {p: (s, e) for p, s, e in zip(d["paths"], d["stamps"], d["emb"])}


def save_cache(path, cache):
    paths = sorted(cache)
    np.savez(
        path,
        paths=np.array(paths),
        stamps=np.array([cache[p][0] for p in paths]),
        emb=np.stack([cache[p][1] for p in paths]).astype(np.float16),
    )


def refresh_cache_keys(cache, hashes, sizes):
    """Moves entries from the old "size:mtime" keys to content hashes, so embeddings made
    before the switch are kept. An entry is kept only if the path and file size still match.
    Returns True if anything changed."""
    changed = False
    for p, (stamp, emb) in list(cache.items()):
        if p in hashes and ":" in stamp and stamp.split(":")[0] == str(sizes[p]):
            cache[p] = (hashes[p], emb)
            changed = True
    return changed


def pick_device(requested):
    if requested:
        return requested
    if torch.cuda.is_available():
        return "cuda"
    if torch.backends.mps.is_available():
        return "mps"
    return "cpu"


def free_device_memory(device):
    gc.collect()
    if device == "cuda":
        torch.cuda.empty_cache()
    elif device == "mps":
        torch.mps.empty_cache()


@torch.no_grad()
def embed_images(model, preprocess, root, paths, device, batch_size, workers):
    loader = DataLoader(ImageSet(root, paths, preprocess), batch_size=batch_size, num_workers=workers)
    out, broken, done, t0 = [], [], 0, time.time()
    for imgs, ok in loader:
        feats = model.encode_image(imgs.to(device, next(model.parameters()).dtype))
        feats = feats / feats.norm(dim=-1, keepdim=True)
        out.append(feats.float().cpu().numpy())
        for j, good in enumerate(ok.tolist()):
            if not good:
                broken.append(paths[done + j])
        done += len(imgs)
        rate = done / (time.time() - t0)
        print(f"\r  embedded {done}/{len(paths)}  ({rate:.1f} img/s, ~{(len(paths) - done) / rate / 60:.0f} min left)   ",
              end="", flush=True)
    print()
    return np.concatenate(out), broken


@torch.no_grad()
def embed_labels(model, tokenizer, labels, device):
    """labels: list of (key, text). Returns (keys, normalized embedding matrix)."""
    keys, rows = [], []
    for key, text in labels:
        templates = OTHER_TEMPLATES if key.startswith("__") else BREED_TEMPLATES
        tok = tokenizer([t.format(text) for t in templates]).to(device)
        e = model.encode_text(tok)
        e = e / e.norm(dim=-1, keepdim=True)
        e = e.mean(0)
        rows.append((e / e.norm()).float().cpu().numpy())
        keys.append(key)
    return keys, np.stack(rows)


def run_model(name, args, root, images, hashes, sizes, labels, device):
    """Embeds the images with one model and returns ({path: result}, set of unreadable paths)."""
    cfg = MODELS[name]
    print(f"\n[{cfg['label']}] loading {cfg['model']} ({cfg['pretrained']}); the first run downloads the weights...")
    model, _, preprocess = open_clip.create_model_and_transforms(cfg["model"], pretrained=cfg["pretrained"])
    model = model.to(device).eval()
    if device != "cpu":
        model = model.half()  # ~15% faster on Apple GPUs; embeddings match fp32 to 0.9999 cosine
    tokenizer = open_clip.get_tokenizer(cfg["model"])

    cache_path = args.out / f"embeddings-{cfg['model']}-{cfg['pretrained']}.npz"
    cache = load_cache(cache_path)
    dirty = refresh_cache_keys(cache, hashes, sizes)
    todo = [p for p in images if p not in cache or cache[p][0] != hashes[p]]
    print(f"[{cfg['label']}] {len(images) - len(todo)} cached, {len(todo)} to embed")
    broken = []
    if todo:
        emb, broken = embed_images(model, preprocess, root, todo, device, args.batch_size, args.workers)
        for p, e in zip(todo, emb):
            if p not in broken:
                cache[p] = (hashes[p], e)
        dirty = True
    if dirty:
        save_cache(cache_path, cache)
    # Images that failed in an earlier run have no up-to-date cache entry.
    broken = set(broken) | {p for p in images if p not in cache or cache[p][0] != hashes[p]}

    keys, text = embed_labels(model, tokenizer, labels, device)
    # SigLIP is trained with a per-label sigmoid (plus logit_bias), CLIP with a softmax.
    # A softmax over the scaled logits works for both: the bias is the same for every
    # label so it cancels, and the ranking is unchanged. SigLIP's probabilities come
    # out sharper, so --min-conf may want a different value than with CLIP.
    scale = model.logit_scale.exp().item()
    del model
    free_device_memory(device)

    ok_paths = [p for p in images if p not in broken]
    if not ok_paths:
        return {}, broken
    img = np.stack([cache[p][1] for p in ok_paths]).astype(np.float32)
    logits = scale * img @ text.T
    logits -= logits.max(1, keepdims=True)
    probs = np.exp(logits)
    probs /= probs.sum(1, keepdims=True)
    return score(keys, probs, ok_paths, args), broken


def score(keys, probs, paths, args):
    key_index = {k: i for i, k in enumerate(keys)}
    non_dog_idx = [key_index[k] for k in NON_DOG_LABELS]
    out = {}
    for i, path in enumerate(paths):
        folder = path.split("/")[0]
        pr = probs[i]
        order = np.argsort(-pr)
        top = [(keys[j], float(pr[j])) for j in order[:5]]
        non_dog = float(pr[non_dog_idx].sum())
        reason, folder_prob, rank = "", None, None

        if folder not in SKIP_BREED_CHECK:
            group = [key_index[g] for g in group_of(folder) if g in key_index]
            folder_prob = float(pr[group].sum())
            rank = int(min(np.where(np.isin(order, group))[0])) + 1

        if non_dog >= args.non_dog_conf:
            reason = "not a dog?"
        elif rank is not None and rank > args.top_k and top[0][1] >= args.min_conf:
            reason = "breed mismatch?"

        out[path] = {
            "reason": reason, "folder_prob": folder_prob, "folder_rank": rank, "non_dog": non_dog, "top": top,
            # Sort key: how much more the model believes its top guess than the folder.
            "score": non_dog if reason == "not a dog?" else top[0][1] - (folder_prob or 0),
        }
    return out


def write_csv(path, images, results, broken):
    fields = ["path", "folder", "flag", "folder_prob", "folder_rank", "non_dog_prob"] + \
             [f"guess{n}{s}" for n in range(1, 6) for s in ("", "_prob")]
    with open(path, "w", newline="") as fh:
        w = csv.DictWriter(fh, fieldnames=fields)
        w.writeheader()
        for p in images:
            folder = p.split("/")[0]
            if p in broken:
                w.writerow({"path": p, "folder": folder, "flag": "unreadable image"})
                continue
            r = results[p]
            w.writerow({
                "path": p, "folder": folder, "flag": r["reason"],
                "folder_prob": "" if r["folder_prob"] is None else f"{r['folder_prob']:.3f}",
                "folder_rank": "" if r["folder_rank"] is None else r["folder_rank"],
                "non_dog_prob": f"{r['non_dog']:.3f}",
                **{f"guess{n + 1}": k for n, (k, _) in enumerate(r["top"])},
                **{f"guess{n + 1}_prob": f"{v:.3f}" for n, (_, v) in enumerate(r["top"])},
            })


def main():
    args = parse_args()
    root = args.images.resolve()
    if not root.is_dir():
        sys.exit(f"Image folder not found: {root}\nRun `make fetch-images` from the repo root first.")
    args.out.mkdir(parents=True, exist_ok=True)
    device = pick_device(args.device)

    images = find_images(root, args.breeds)
    if not images:
        sys.exit(f"No images found in {root}")
    breed_folders = all_breed_folders(root)
    labels = [(f, display_name(f)) for f in breed_folders] + list(NON_DOG_LABELS.items())
    models = [m for m in MODELS if m in args.models]
    print(f"{len(images)} images in {root}, {len(breed_folders)} breed labels, "
          f"models: {', '.join(MODELS[m]['label'] for m in models)}, device={device}")

    print("Hashing images...")
    sizes = {p: (root / p).stat().st_size for p in images}
    hashes = {p: content_hash(root / p) for p in images}

    results, broken = {}, set()
    for m in models:
        results[m], model_broken = run_model(m, args, root, images, hashes, sizes, labels, device)
        broken |= model_broken
        csv_path = args.out / f"results-{m}.csv"
        write_csv(csv_path, images, results[m], model_broken)
        flagged = sum(1 for r in results[m].values() if r["reason"])
        print(f"[{MODELS[m]['label']}] flagged {flagged} of {len(images)}, {len(model_broken)} unreadable  ->  {csv_path}")

    # One report item per image that any model flagged, with every model's view of it.
    items = []
    for p in images:
        folder = p.split("/")[0]
        if p in broken:
            items.append({"path": p, "folder": folder, "flaggedBy": [], "reasons": ["unreadable image"],
                          "results": {}, "sort": [len(models) + 1, 2.0]})
            continue
        per_model = {m: results[m][p] for m in models}
        flagged_by = [m for m in models if per_model[m]["reason"]]
        if not flagged_by:
            continue
        items.append({
            "path": p, "folder": folder, "flaggedBy": flagged_by,
            "reasons": sorted({per_model[m]["reason"] for m in flagged_by}),
            "results": {m: {k: v for k, v in r.items() if k != "score"} for m, r in per_model.items()},
            # Images every model flags first, then the most confident disagreement.
            "sort": [len(flagged_by), max(per_model[m]["score"] for m in flagged_by)],
        })
    items.sort(key=lambda it: (-it["sort"][0], -it["sort"][1]))
    flagged_set = {it["path"] for it in items}

    # Reference photos: the 4 unflagged images per breed the models are most sure about.
    folder_scores = {}
    for p in images:
        folder = p.split("/")[0]
        if p in flagged_set or folder in SKIP_BREED_CHECK:
            continue
        folder_scores.setdefault(folder, []).append(
            (sum(results[m][p]["folder_prob"] for m in models) / len(models), p))
    samples = {f: [p for _, p in sorted(s, reverse=True)[:4]] for f, s in folder_scores.items()}

    data = {
        "generated": datetime.now().strftime("%Y-%m-%d %H:%M"),
        "models": [{"key": m, "label": MODELS[m]["label"],
                    "name": f"{MODELS[m]['model']} / {MODELS[m]['pretrained']}"} for m in models],
        "settings": {"top_k": args.top_k, "min_conf": args.min_conf, "non_dog_conf": args.non_dog_conf},
        "checked": len(images),
        "imageRoot": Path(os.path.relpath(root, args.out.resolve())).as_posix() + "/",
        "breeds": {f: display_name(f) for f in breed_folders},
        "nonDog": NON_DOG_LABELS,
        "samples": samples,
        "items": items,
    }
    template = (HERE / "report_template.html").read_text()
    payload = json.dumps(data).replace("</", "<\\/")
    report = template.replace("/*__DATA__*/null", payload).replace("__TITLE__", html.escape(
        f"Breed check: {len(items)} flagged of {len(images)}"))
    report_path = args.out / "report.html"
    report_path.write_text(report)

    print(f"\n{len(items)} of {len(images)} images flagged by at least one model:")
    for n in range(len(models), 0, -1):
        count = sum(1 for it in items if len(it["flaggedBy"]) == n)
        what = "all models" if n == len(models) and n > 1 else f"{n} model{'s' * (n > 1)}"
        print(f"  {count} flagged by {what}")
    if broken:
        print(f"  {len(broken)} unreadable")
    print(f"  {report_path}")


if __name__ == "__main__":
    main()
