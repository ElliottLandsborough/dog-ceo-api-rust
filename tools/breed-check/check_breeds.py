#!/usr/bin/env python3
"""Check every dog image against its breed folder with a zero-shot CLIP model.

Writes to the output folder:
  results.csv   one row per image: folder, best guesses, probabilities, flag
  report.html   a page to review flagged images one at a time and export
                decisions.json for apply_decisions.py

Image embeddings are cached, so a rerun only processes new or changed images,
and changing --top-k / --min-conf afterwards is near-instant.
"""

import argparse
import csv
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
IMAGE_EXTS = {".jpg", ".jpeg", ".png", ".webp", ".gif"}
BREED_TEMPLATES = [
    "a photo of a {}, a type of dog.",
    "a close-up photo of a {}, a type of dog.",
    "a photo of my {}.",
]
OTHER_TEMPLATES = ["a photo of {}.", "a close-up photo of {}."]


def parse_args():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--repo", type=Path, default=HERE.parent.parent, help="repo root holding the breed folders")
    p.add_argument("--out", type=Path, default=HERE / "output", help="where results and cache go")
    p.add_argument("--breeds", nargs="*", help="only check these folders (default: all)")
    p.add_argument("--top-k", type=int, default=3,
                   help="flag an image when its folder's breed is not among the model's top K guesses")
    p.add_argument("--min-conf", type=float, default=0.25,
                   help="...and the model's top guess has at least this probability")
    p.add_argument("--non-dog-conf", type=float, default=0.5,
                   help="flag as 'not a dog?' when non-dog labels together reach this probability")
    # SigLIP so400m: the most accurate zero-shot model open_clip ships that runs on a laptop.
    # The previous, ~3x faster default was --model ViT-L-14 --pretrained datacomp_xl_s13b_b90k.
    p.add_argument("--model", default="ViT-SO400M-14-SigLIP-384")
    p.add_argument("--pretrained", default="webli")
    p.add_argument("--batch-size", type=int, default=16)
    p.add_argument("--workers", type=int, default=4)
    p.add_argument("--device", default=None, help="cuda, mps or cpu (default: best available)")
    return p.parse_args()


def find_images(repo: Path, only):
    folders = sorted(
        d.name for d in repo.iterdir()
        if d.is_dir() and not d.name.startswith(".") and d.name != "tools"
    )
    if only:
        missing = set(only) - set(folders)
        if missing:
            sys.exit(f"Unknown folder(s): {', '.join(sorted(missing))}")
        folders = [f for f in folders if f in only]
    images = []
    for f in folders:
        for p in sorted((repo / f).iterdir()):
            if p.is_file() and p.suffix.lower() in IMAGE_EXTS:
                images.append(f"{f}/{p.name}")
    return images


def all_breed_folders(repo: Path):
    """Every breed folder that has images: the label set is always the full list,
    even when --breeds narrows which images get checked."""
    out = []
    for d in sorted(repo.iterdir()):
        if (d.is_dir() and not d.name.startswith(".") and d.name != "tools"
                and d.name not in SKIP_BREED_CHECK
                and any(p.suffix.lower() in IMAGE_EXTS for p in d.iterdir())):
            out.append(d.name)
    return out


class ImageSet(Dataset):
    def __init__(self, repo, paths, preprocess):
        self.repo, self.paths, self.preprocess = repo, paths, preprocess
        # Placeholder for unreadable files, shaped like a real input (224px, 384px, ... per model).
        self.blank = preprocess(Image.new("RGB", (64, 64)))

    def __len__(self):
        return len(self.paths)

    def __getitem__(self, i):
        try:
            with Image.open(self.repo / self.paths[i]) as im:
                return self.preprocess(im.convert("RGB")), True
        except Exception:
            return torch.zeros_like(self.blank), False


def stamp(repo, rel):
    st = (repo / rel).stat()
    return f"{st.st_size}:{int(st.st_mtime)}"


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


def pick_device(requested):
    if requested:
        return requested
    if torch.cuda.is_available():
        return "cuda"
    if torch.backends.mps.is_available():
        return "mps"
    return "cpu"


@torch.no_grad()
def embed_images(model, preprocess, repo, paths, device, batch_size, workers):
    loader = DataLoader(ImageSet(repo, paths, preprocess), batch_size=batch_size, num_workers=workers)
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


def main():
    args = parse_args()
    repo = args.repo.resolve()
    args.out.mkdir(parents=True, exist_ok=True)
    device = pick_device(args.device)

    images = find_images(repo, args.breeds)
    breed_folders = all_breed_folders(repo)
    print(f"{len(images)} images to check, {len(breed_folders)} breed labels, device={device}")

    print(f"Loading {args.model} ({args.pretrained}); the first run downloads the weights...")
    model, _, preprocess = open_clip.create_model_and_transforms(args.model, pretrained=args.pretrained)
    model = model.to(device).eval()
    if device != "cpu":
        model = model.half()  # ~15% faster on Apple GPUs; embeddings match fp32 to 0.9999 cosine
    tokenizer = open_clip.get_tokenizer(args.model)

    cache_path = args.out / f"embeddings-{args.model}-{args.pretrained}.npz"
    cache = load_cache(cache_path)
    stamps = {p: stamp(repo, p) for p in images}
    todo = [p for p in images if p not in cache or cache[p][0] != stamps[p]]
    print(f"{len(images) - len(todo)} cached, {len(todo)} to embed")
    broken = []
    if todo:
        emb, broken = embed_images(model, preprocess, repo, todo, device, args.batch_size, args.workers)
        for p, e in zip(todo, emb):
            if p not in broken:
                cache[p] = (stamps[p], e)
        save_cache(cache_path, cache)
    # Images that failed in an earlier run have no cache entry.
    broken = sorted(set(broken) | {p for p in images if p not in cache})

    labels = [(f, display_name(f)) for f in breed_folders] + list(NON_DOG_LABELS.items())
    keys, text = embed_labels(model, tokenizer, labels, device)
    key_index = {k: i for i, k in enumerate(keys)}
    non_dog_idx = [key_index[k] for k in NON_DOG_LABELS]
    # SigLIP is trained with a per-label sigmoid (plus logit_bias), CLIP with a softmax.
    # A softmax over the scaled logits works for both: the bias is the same for every
    # label so it cancels, and the ranking is unchanged. SigLIP's probabilities come
    # out sharper, so --min-conf may want a different value than with CLIP.
    scale = model.logit_scale.exp().item()

    ok_paths = [p for p in images if p in cache]
    img = np.stack([cache[p][1] for p in ok_paths]).astype(np.float32)
    logits = scale * img @ text.T
    logits -= logits.max(1, keepdims=True)
    probs = np.exp(logits)
    probs /= probs.sum(1, keepdims=True)

    rows, flagged = [], []
    folder_scores = {}  # folder -> [(prob, path)] for picking reference images
    for i, path in enumerate(ok_paths):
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
            folder_scores.setdefault(folder, []).append((folder_prob, path))

        if non_dog >= args.non_dog_conf:
            reason = "not a dog?"
        elif rank is not None and rank > args.top_k and top[0][1] >= args.min_conf:
            reason = "breed mismatch?"

        rows.append({
            "path": path, "folder": folder, "flag": reason,
            "folder_prob": "" if folder_prob is None else f"{folder_prob:.3f}",
            "folder_rank": "" if rank is None else rank,
            "non_dog_prob": f"{non_dog:.3f}",
            **{f"guess{n + 1}": k for n, (k, _) in enumerate(top)},
            **{f"guess{n + 1}_prob": f"{v:.3f}" for n, (_, v) in enumerate(top)},
        })
        if reason:
            flagged.append({
                "path": path, "folder": folder, "reason": reason,
                "folder_prob": folder_prob, "folder_rank": rank, "non_dog": non_dog,
                "top": top,
                # Sort key: how much more the model believes its top guess than the folder.
                "score": (non_dog if reason == "not a dog?" else top[0][1] - (folder_prob or 0)),
            })
    for p in broken:
        flagged.append({"path": p, "folder": p.split("/")[0], "reason": "unreadable image",
                        "folder_prob": None, "folder_rank": None, "non_dog": None, "top": [], "score": 2.0})
        rows.append({"path": p, "folder": p.split("/")[0], "flag": "unreadable image"})

    flagged.sort(key=lambda f: -f["score"])
    flagged_set = {f["path"] for f in flagged}

    csv_path = args.out / "results.csv"
    fields = ["path", "folder", "flag", "folder_prob", "folder_rank", "non_dog_prob"] + \
             [f"guess{n}{s}" for n in range(1, 6) for s in ("", "_prob")]
    with open(csv_path, "w", newline="") as fh:
        w = csv.DictWriter(fh, fieldnames=fields)
        w.writeheader()
        w.writerows(rows)

    # Reference photos: the 4 images per breed the model is most sure about.
    samples = {}
    for folder, scored in folder_scores.items():
        scored = [s for s in scored if s[1] not in flagged_set]
        samples[folder] = [p for _, p in sorted(scored, reverse=True)[:4]]

    data = {
        "generated": datetime.now().strftime("%Y-%m-%d %H:%M"),
        "model": f"{args.model} / {args.pretrained}",
        "settings": {"top_k": args.top_k, "min_conf": args.min_conf, "non_dog_conf": args.non_dog_conf},
        "checked": len(images),
        "imageRoot": os.path.relpath(repo, args.out.resolve()).replace(os.sep, "/") + "/",
        "breeds": {f: display_name(f) for f in breed_folders},
        "nonDog": NON_DOG_LABELS,
        "samples": samples,
        "items": flagged,
    }
    template = (HERE / "report_template.html").read_text()
    payload = json.dumps(data).replace("</", "<\\/")
    report = template.replace("/*__DATA__*/null", payload).replace("__TITLE__", html.escape(
        f"Breed check: {len(flagged)} flagged of {len(images)}"))
    report_path = args.out / "report.html"
    report_path.write_text(report)

    counts = {}
    for f in flagged:
        counts[f["reason"]] = counts.get(f["reason"], 0) + 1
    print(f"\nFlagged {len(flagged)} of {len(images)} images: " +
          ", ".join(f"{n} {r}" for r, n in counts.items()))
    print(f"  {csv_path}\n  {report_path}")


if __name__ == "__main__":
    main()
