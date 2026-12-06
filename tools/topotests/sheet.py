import sys, glob, os
from PIL import Image, ImageDraw
out = sys.argv[1]
names = sorted({os.path.basename(p).split('_')[0] for p in glob.glob(out + '/*_0.08*.png')})
for n in names:
    files = [f'{out}/{n}_0.080.png', f'{out}/{n}_0.081.png', f'{out}/{n}_0.08q0.png', f'{out}/{n}_0.08q1.png']
    ims = [Image.open(f).convert('RGB').resize((700, 700)) for f in files if os.path.exists(f)]
    if not ims: continue
    sheet = Image.new('RGB', (1400, 1400))
    for i, im in enumerate(ims):
        sheet.paste(im, ((i % 2) * 700, (i // 2) * 700))
    ImageDraw.Draw(sheet).text((10, 10), n, fill=(255, 255, 255))
    sheet.save(f'{out}/sheet_{n}.png')
