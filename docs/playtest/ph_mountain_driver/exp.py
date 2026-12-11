import sys,math,struct,zlib; sys.path.insert(0,'/tmp/atk')
import cl; cl.use('aph')
from cl import *
from PIL import Image
def swoosh(path):
    im=Image.open(path).convert('RGB').crop((0,192,256,384)); n=0
    for r,g,b in im.getdata():
        if g>225 and b>150 and r<200 and g>=r+40: n+=1
    return n
def circle(cx,cy,R=36,frames=24,turns=1.15,sense=1,start=0.0,hold=None):
    pts=[]
    for k in range(frames):
        a=start+sense*2*math.pi*turns*k/frames
        pts.append((round(cx+R*math.sin(a)),round(cy-R*math.cos(a))))
    return pts
def trial(pts,snap='atk_sword',pre=None,tag='x'):
    c('restore '+snap); run(10)
    if pre: pre()
    best=0
    for i,p in enumerate(pts):
        run(1,0,p)
    for i in range(30):
        run(1,0); 
        if i%3==0:
            shot(f'/tmp/atk/{tag}.png'); best=max(best,swoosh(f'/tmp/atk/{tag}.png'))
    return best
if __name__=='__main__':
    print('idle',trial([]))
    print('spin pad-like',trial(circle(128,96)))
