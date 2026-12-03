import glob, re, math, os
from PIL import Image, ImageDraw, ImageFont
def load(S):
    out={}
    for f in sorted(glob.glob(S+'/*.txt'), key=lambda f:int(os.path.basename(f)[:-4])):
        B=[];P=[];T=[]
        with open(f) as h:
            head=h.readline().strip()
            for line in h:
                n=[float(x) for x in re.findall(r'-?\d+\.?\d*(?:e-?\d+)?', line[2:])]
                if line[0]=='B': B.append((n[0],n[1])); P.append(n[2:5])
                else: T.append([n[0:3],n[3:6],n[6:9]])
        out[int(os.path.basename(f)[:-4])]=(head,B,P,T)
    return out
def outline(d, B, box, dot=4):
    x0,y0,x1,y1=box
    lx=min(p[0] for p in B); hx=max(p[0] for p in B); ly=min(p[1] for p in B); hy=max(p[1] for p in B)
    k=min((x1-x0)/max(hx-lx,1e-9),(y1-y0)/max(hy-ly,1e-9))
    ox=(x0+x1)/2-k*(lx+hx)/2; oy=(y0+y1)/2+k*(ly+hy)/2
    q=[(ox+k*p[0], oy-k*p[1]) for p in B]
    d.line(q+[q[0]], fill=(120,120,120), width=max(1,dot//3))
    for x,y in q: d.ellipse((x-dot,y-dot,x+dot,y+dot), fill=(0,0,0))
    return k
