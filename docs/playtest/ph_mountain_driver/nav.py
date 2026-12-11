import sys; sys.path.insert(0,'/tmp/atk')
import cl; cl.use('aph')
from cl import *
from PIL import Image
def marker():
    shot('/tmp/atk/nv.png'); im=Image.open('/tmp/atk/nv.png').convert('RGB')
    xs=[];ys=[]
    for y in range(0,190):
        for x in range(0,256):
            r,g,b=im.getpixel((x,y))
            if r>230 and 200<g<245 and b<60: xs.append(x); ys.append(y)
    if not xs: return None
    return (sum(xs)/len(xs),sum(ys)/len(ys))
def goto(tx,ty,steps=200,tol=5):
    last=None; stuck=0; trial=0
    for s in range(steps):
        m=marker()
        if m is None: c('pad 6 0x0 0 0'); continue
        dx,dy=tx-m[0],ty-m[1]
        if abs(dx)<tol and abs(dy)<tol: return m
        if last and abs(m[0]-last[0])+abs(m[1]-last[1])<0.6: stuck+=1
        else: stuck=0
        last=m
        opts=[]
        pri=[(0,1) if dy<0 else (0,-1),(1,0) if dx>0 else (-1,0)]
        if abs(dx)>abs(dy): pri.reverse()
        lx,ly=pri[(stuck//3)%2] if stuck<6 else ((-pri[0][0],-pri[0][1]) if stuck<9 else pri[1])
        if abs(dx)<tol: lx,ly=(0,pri[0][1]) if False else pri[0] if pri[0][0]==0 else pri[1]
        c(f'pad 8 0x0 {lx} {ly}')
    return marker()
if __name__=='__main__':
    c('restore atk_dfirst'); run(5)
    print(marker())
    print(goto(float(sys.argv[1]),float(sys.argv[2]),steps=int(sys.argv[3])))
    shot('/tmp/atk/nvend.png')
