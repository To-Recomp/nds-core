import sys; sys.path.insert(0,'/tmp/atk')
from nav import *
def trial(lo,hi,val=1):
    c('restore atk_door2'); run(2)
    for a in range(lo,hi): poke(a,val,1)
    c('pad 50 0x0 0 1.0')
    m=marker(); return m
lo,hi,step=int(sys.argv[1],16),int(sys.argv[2],16),int(sys.argv[3],16)
for a in range(lo,hi,step):
    m=trial(a,a+step)
    if m is None or m[1]<58: print('HIT',hex(a),m,flush=True)
print('done')
