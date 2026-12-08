import sys, glob, os, re
from PIL import Image, ImageDraw
# One 2x2 sheet per (model, edge): the two sides of the fill and the two quad-defect views the runner writes.
out = sys.argv[1]
pairs = []
for p in sorted(glob.glob(out + '/*.txt')):
    m = re.match(r'(.+)_([0-9.]+)\.txt$', os.path.basename(p))  # e.g. TopoTest01_0.08.txt; the edge may be any value
    if m:
        pairs.append((m.group(1), m.group(2)))
for n, e in pairs:
    files = [f'{out}/{n}_{e}{s}.png' for s in ('0', '1', 'q0', 'q1')]
    ims = [Image.open(f).convert('RGB').resize((700, 700)) for f in files if os.path.exists(f)]
    if not ims: continue
    sheet = Image.new('RGB', (1400, 1400))
    for i, im in enumerate(ims):
        sheet.paste(im, ((i % 2) * 700, (i // 2) * 700))
    ImageDraw.Draw(sheet).text((10, 10), f'{n} {e}', fill=(255, 255, 255))
    sheet.save(f'{out}/sheet_{n}_{e}.png')
