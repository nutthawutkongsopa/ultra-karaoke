#!/usr/bin/env python3
# Usage: python3 tools/slice_icons.py <sheet.png> <out_dir>   (needs Pillow + numpy)
# Cuts a sheet of instrument pictures on a dark background into transparent 128px icons.
# Split a sheet of instrument pictures on a dark background into transparent 128px icons,
# by connected components of the foreground (not a fixed grid).
import sys, numpy as np
from PIL import Image
from collections import deque

src, out = sys.argv[1], sys.argv[2]
im = np.asarray(Image.open(src).convert("RGB")).astype(np.int32)
H, W, _ = im.shape

# background: smooth navy gradient -> estimate per row band from the median of dark pixels
lum = im.sum(-1)
ref = np.median(im[lum < np.percentile(lum, 40)], axis=0)
dist = np.sqrt(((im - ref) ** 2).sum(-1))
fg = dist > 42

# label 4-connected components
lab = np.zeros((H, W), np.int32)
comps = []
cur = 0
for y0 in range(H):
    row = fg[y0]
    for x0 in np.nonzero(row & (lab[y0] == 0))[0]:
        if lab[y0, x0]:
            continue
        cur += 1
        q = deque([(y0, x0)]); lab[y0, x0] = cur
        ys = []; xs = []
        while q:
            y, x = q.popleft(); ys.append(y); xs.append(x)
            for ny, nx in ((y + 1, x), (y - 1, x), (y, x + 1), (y, x - 1)):
                if 0 <= ny < H and 0 <= nx < W and fg[ny, nx] and not lab[ny, nx]:
                    lab[ny, nx] = cur; q.append((ny, nx))
        comps.append((cur, len(ys), min(ys), max(ys), min(xs), max(xs)))

big = [c for c in comps if c[1] >= 600]
small = [c for c in comps if 15 <= c[1] < 600]
groups = {c[0]: {c[0]} for c in big}
box = {c[0]: [c[2], c[3], c[4], c[5]] for c in big}

def gap(a, b):  # distance between boxes [y0,y1,x0,x1]
    dy = max(0, max(a[0], b[0]) - min(a[1], b[1]))
    dx = max(0, max(a[2], b[2]) - min(a[3], b[3]))
    return max(dx, dy)

# merge big pieces that nearly touch (an accordion's halves, a pair of claves)
merged = True
while merged:
    merged = False
    keys = list(groups)
    for i, a in enumerate(keys):
        for b in keys[i + 1:]:
            if a in groups and b in groups and gap(box[a], box[b]) <= 8:
                ba, bb = box[a], box[b]
                # only parts of ONE instrument: the union must stay instrument-sized
                if max(ba[3], bb[3]) - min(ba[2], bb[2]) > 110 or max(ba[1], bb[1]) - min(ba[0], bb[0]) > 130:
                    continue
                groups[a] |= groups.pop(b)
                ba, bb = box[a], box.pop(b)
                box[a] = [min(ba[0], bb[0]), max(ba[1], bb[1]), min(ba[2], bb[2]), max(ba[3], bb[3])]
                merged = True
big = [c for c in big if c[0] in groups]

# attach small bits (sticks, beaters, strings) to the nearest big piece if close
for c in small:
    b = [c[2], c[3], c[4], c[5]]
    best = min(big, key=lambda g: gap(b, box[g[0]]), default=None)
    if best and gap(b, box[best[0]]) <= 14:
        groups[best[0]].add(c[0])
        bb = box[best[0]]; box[best[0]] = [min(bb[0], b[0]), max(bb[1], b[1]), min(bb[2], b[2]), max(bb[3], b[3])]

# reading order: by row (centre y in 8 bands), then x
items = sorted(groups, key=lambda g: (int(((box[g][0] + box[g][1]) / 2) // (H / 8)), box[g][2]))
n = 0
for g in items:
    y0, y1, x0, x1 = box[g]
    if (y1 - y0) < 20 or (x1 - x0) < 20:
        continue
    sub = im[y0:y1 + 1, x0:x1 + 1]
    m = np.isin(lab[y0:y1 + 1, x0:x1 + 1], list(groups[g]))
    d = dist[y0:y1 + 1, x0:x1 + 1]
    # fill holes: dark parts inside the outline (a black piano body) belong to the instrument;
    # only what connects to the crop border without crossing the item is background
    h, w = m.shape
    outside = np.zeros_like(m)
    q = deque((y, x) for y in range(h) for x in (0, w - 1) if not m[y, x])
    q.extend((y, x) for x in range(w) for y in (0, h - 1) if not m[y, x])
    for y, x in q:
        outside[y, x] = True
    while q:
        y, x = q.popleft()
        for ny, nx in ((y + 1, x), (y - 1, x), (y, x + 1), (y, x - 1)):
            if 0 <= ny < h and 0 <= nx < w and not m[ny, nx] and not outside[ny, nx]:
                outside[ny, nx] = True; q.append((ny, nx))
    holes = ~m & ~outside
    # holes that are mostly background colour and large are real gaps (harp strings) - keep those open
    alpha = np.where(m, np.clip((d - 30) / 35, 0.4, 1.0), 0.0)
    alpha = np.where(holes & (d > 12), 1.0, alpha)
    rgba = np.dstack([sub, (alpha * 255).astype(np.int32)]).astype(np.uint8)
    img = Image.fromarray(rgba, "RGBA")
    img.thumbnail((116, 116), Image.LANCZOS)
    canvas = Image.new("RGBA", (128, 128), (0, 0, 0, 0))
    canvas.paste(img, ((128 - img.width) // 2, (128 - img.height) // 2), img)
    canvas.save(f"{out}/{n:03d}.png")
    n += 1
print("components", len(comps), "big", len(big), "icons", n)
