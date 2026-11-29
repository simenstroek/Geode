"""Prototype: a whole-terrain generator (not a residual on the input), used like img2img: the input heightmap mixed with noise
at a strength, then the remaining flow steps. At strength 0.9 the input is a gentle suggestion; at 0.3 mostly kept.

Training data is read at game scale, 2:1: every tile is shrunk by half in all three axes (same slopes, features half the
size), so the model makes landforms smaller than real ones. Patches are 256 cells of 2 to 10 m (game), 0.5 to 2.5 km.

    NOISER_ML_CELL=4 python tools/ml/gen.py train --data E:/_NoiserML/lidar_4m --out E:/_NoiserML/runs/gen1 --steps 12000

The network is flow.FlowNet with no input features (only the noisy patch), conditioned on type, relief (std, game m)
and cell size (game m). A patch is (height - mean) / std.
"""

import argparse
import copy
import os
import queue
import threading
import time

import numpy as np
import torch
import torch.nn as nn
import torch.nn.functional as F

import terrain_ml as T
from flow import FlowNet

GAME = 0.5  # game scale: real metres times this


def make_net(chs):
    net = FlowNet(tuple(chs))
    net.inp = nn.Conv2d(1, chs[0], 3, padding=1)  # the noisy patch alone
    return net


def train(args):
    dev = "cuda"
    torch.backends.cudnn.benchmark = True
    if os.environ.get("NOISER_ML_GPU_GB"):
        # Stay in the card's own memory: on Windows a process past it spills into shared system memory, several times slower.
        total = torch.cuda.get_device_properties(0).total_memory / 2**30
        torch.cuda.set_per_process_memory_fraction(min(1.0, float(os.environ["NOISER_ML_GPU_GB"]) / total))
    os.makedirs(args.out, exist_ok=True)
    tiles = T.load_tiles(args.data, False)
    print("tiles:", {k: len(v) for k, v in tiles.items()}, flush=True)
    q = queue.Queue(maxsize=6)

    def producer(seed):
        rng = np.random.default_rng(seed)
        while True:
            q.put(T.sample_batch(tiles, args.batch, rng, scale_choices=(1, 2, 4)))

    for s in range(2):
        threading.Thread(target=producer, args=(args.seed * 2 + s,), daemon=True).start()
    net = make_net(args.chs).to(dev)
    ema = copy.deepcopy(net).eval()
    opt = torch.optim.AdamW(net.parameters(), args.lr, weight_decay=0.0)
    first = 1
    if args.resume:
        ck = torch.load(os.path.join(args.out, "ckpt.pt"), map_location=dev, weights_only=False)
        net.load_state_dict(ck["net"]), ema.load_state_dict(ck["ema"]), opt.load_state_dict(ck["opt"])
        first = ck["step"] + 1
        print(f"resumed at step {first}", flush=True)
    print("parameters:", sum(p.numel() for p in net.parameters()), flush=True)
    log = open(os.path.join(args.out, "log.csv"), "a" if args.resume else "w")
    t0, avg = time.time(), 0.0
    for step in range(first, args.steps + 1):
        opt.zero_grad(set_to_none=True)
        for _ in range(args.accum):
            fine, _, tid, cell, _ = q.get()
            h = torch.from_numpy(fine).to(dev).unsqueeze(1) * GAME
            std = h.flatten(1).std(dim=1).clamp(min=0.05)
            x1 = (h - h.mean(dim=(2, 3), keepdim=True)) / std.view(-1, 1, 1, 1)
            tid, cell = torch.from_numpy(tid).long().to(dev), torch.from_numpy(cell).to(dev) * GAME
            x0 = torch.randn_like(x1)
            t = torch.sigmoid(torch.randn(x1.shape[0], device=dev))
            xt = (1 - t.view(-1, 1, 1, 1)) * x0 + t.view(-1, 1, 1, 1) * x1
            feats = xt[:, :0]
            with torch.autocast("cuda", dtype=torch.bfloat16):
                v = net(xt, feats, t, tid, std, cell, uncond=torch.rand(tid.shape[0], device=dev) < 0.1).float()
            loss = F.mse_loss(v, x1 - x0)
            if not torch.isfinite(loss):
                raise SystemExit(f"loss not finite at step {step}")
            (loss / args.accum).backward()
        torch.nn.utils.clip_grad_norm_(net.parameters(), 1.0)
        opt.step()
        with torch.no_grad():
            for pe, p in zip(ema.parameters(), net.parameters()):
                pe.lerp_(p, 1 - 0.999)
        avg += loss.item()
        if step % 250 == 0:
            line = f"{step},{avg / 250:.4f},{time.time() - t0:.0f}"
            print(line, flush=True)
            log.write(line + "\n")
            log.flush()
            avg = 0.0
        if step % 2000 == 0 or step == args.steps:
            torch.save({"net": net.state_dict(), "ema": ema.state_dict(), "opt": opt.state_dict(), "step": step, "chs": list(args.chs)},
                       os.path.join(args.out, "ckpt.pt"))


def load(path, dev="cuda"):
    ck = torch.load(path, map_location=dev, weights_only=False)
    net = make_net(ck["chs"]).to(dev)
    net.load_state_dict(ck["ema"])
    return net.eval()


@torch.no_grad()
def img2img(h, kind, cell_m, net, strength, steps=16, seed=0, guidance=2.0, dev="cuda", x0=None):
    """h [256, 256] game metres at cell_m. strength 0: h back; 1: a new terrain with h's mean and relief only.
    x0: the starting noise (default from seed)."""
    x_in = torch.from_numpy(np.asarray(h, np.float32))[None, None].to(dev)
    mean, std = x_in.mean(), x_in.std().clamp(min=0.05)
    x1 = (x_in - mean) / std
    g = torch.Generator(dev).manual_seed(seed)
    t0 = 1.0 - strength
    noise = torch.randn(x1.shape, device=dev, generator=g) if x0 is None else torch.from_numpy(np.asarray(x0, np.float32))[None, None].to(dev)
    x = (1 - t0) * noise + t0 * x1
    tid = torch.tensor([T.TYPES.index(kind)], device=dev)
    sig, cell = std.view(1), torch.tensor([cell_m], device=dev)
    n = max(1, round(steps * strength))
    for i in range(n):
        t = torch.full((1,), t0 + (1 - t0) * i / n, device=dev)
        with torch.autocast("cuda", dtype=torch.bfloat16, enabled=dev == "cuda"):
            v = net(x, x[:, :0], t, tid, sig, cell).float()
            if guidance != 1.0:
                vm = net(x, x[:, :0], t, None, sig, cell).float()
                v = vm + guidance * (v - vm)
        x = x + v * (1 - t0) / n
    return (x * std + mean)[0, 0].cpu().numpy()


def starts(n, tile, overlap):
    s = list(range(0, n - tile + 1, tile - overlap))
    return s if s[-1] == n - tile else s + [n - tile]


@torch.no_grad()
def img2img_tiled(h, kind, cell_m, net, strength, steps=16, seed=0, guidance=2.0, dev="cuda", x0=None, tile=256, overlap=64, norm=None):
    """img2img over a map larger than a patch: tiles share one state, their velocities blended (Hann windows) every step.
    The state is normalised by smooth local fields (a Gaussian of half a tile), so every tile sees about zero mean and
    unit spread, as in training; each tile is conditioned on its mean local spread. A map of one tile is img2img.
    `norm`: the fields' radius in cells (default half a tile). Smaller keeps the larger shapes in the mean field, so they
    come back as they were at any strength, and only the smaller scales are made anew."""
    H, W = h.shape
    if H == tile and W == tile and norm is None:
        return img2img(h, kind, cell_m, net, strength, steps, seed, guidance, dev, x0)
    from scipy.ndimage import gaussian_filter
    h = np.asarray(h, np.float64)
    ns = tile / 2 if norm is None else norm
    m = gaussian_filter(h, ns, mode="nearest", truncate=3.0)
    s = np.maximum(np.sqrt(gaussian_filter((h - m) ** 2, ns, mode="nearest", truncate=3.0)), 0.05)
    t0 = 1.0 - strength
    if x0 is None:
        x0 = torch.randn((H, W), generator=torch.Generator().manual_seed(seed)).numpy()
    x = torch.from_numpy((strength * x0 + t0 * (h - m) / s).astype(np.float32)).to(dev)
    win1 = np.maximum(0.5 - 0.5 * np.cos(2 * np.pi * np.arange(tile) / (tile - 1)), 1e-3)
    win = torch.from_numpy(np.outer(win1, win1).astype(np.float32)).to(dev)
    tiles = [(y, xx, float(s[y:y + tile, xx:xx + tile].mean())) for y in starts(H, tile, overlap) for xx in starts(W, tile, overlap)]
    wsum = torch.zeros((H, W), device=dev)
    for y, xx, _ in tiles:
        wsum[y:y + tile, xx:xx + tile] += win
    tid = torch.tensor([T.TYPES.index(kind)], device=dev)
    cell = torch.tensor([cell_m], device=dev, dtype=torch.float32)
    n = max(1, round(steps * strength))
    for i in range(n):
        t = torch.full((1,), t0 + strength * i / n, device=dev)
        V = torch.zeros((H, W), device=dev)
        for y, xx, sig in tiles:
            xin = x[y:y + tile, xx:xx + tile][None, None]
            sg = torch.tensor([sig], device=dev, dtype=torch.float32)
            with torch.autocast("cuda", dtype=torch.bfloat16, enabled=dev == "cuda"):
                v = net(xin, xin[:, :0], t, tid, sg, cell).float()
                if guidance != 1.0:
                    vm = net(xin, xin[:, :0], t, None, sg, cell).float()
                    v = vm + guidance * (v - vm)
            V[y:y + tile, xx:xx + tile] += v[0, 0] * win
        x = x + V / wsum * strength / n
    return x.cpu().numpy() * s + m


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("cmd", choices=["train"])
    ap.add_argument("--data", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--steps", type=int, default=12000)
    ap.add_argument("--batch", type=int, default=16)
    ap.add_argument("--accum", type=int, default=1, help="batches per optimiser step (less GPU memory, same effective batch)")
    ap.add_argument("--lr", type=float, default=2e-4)
    ap.add_argument("--chs", type=int, nargs=4, default=[40, 80, 120, 160])
    ap.add_argument("--seed", type=int, default=0)
    ap.add_argument("--resume", action="store_true")
    train(ap.parse_args())
