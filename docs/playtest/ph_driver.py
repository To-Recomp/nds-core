import subprocess, os, sys, time
ROM="/mnt/library/games/The Legend of Zelda/Phantom Hourglass/DS/USA/The_Legend_of_Zelda_Phantom_Hourglass_USA_NDS-iND.nds"
D='/home/haegemonia76/Workspace/github/haegemonia76/nds-core/docs/playtest/'
class PH:
    def __init__(s, sav='a.sav', save_out='drv.sav'):
        import shutil; shutil.copy(sav, save_out)
        env=dict(os.environ, NDS_INTERACTIVE='1')
        s.p=subprocess.Popen(['/tmp/target_ph/release/nds-run',ROM,'--headless','--no-audio','--save',save_out],stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True,env=env,bufsize=1)
        s.frame=0
    def cmd(s,c):
        s.p.stdin.write(c+'\n'); s.p.stdin.flush()
        return s.p.stdout.readline().strip()
    def run(s,n,keys=0,xy=None):
        c=f"run {n} {keys:#x}"+(f" {xy[0]} {xy[1]}" if xy else "")
        r=s.cmd(c); s.frame+=n; return r
    def tap(s,x,y,hold=8,after=20,keys=0):
        s.run(hold,keys,(x,y)); s.run(after,keys)
    def walk(s,x,y,n): s.run(n,0,(x,y)); s.run(2)
    def shot(s,path): return s.cmd(f"shot {path}")
    def snap(s,name): return s.cmd(f"snap {name}")
    def restore(s,name):
        s.p.stdin.write(f"restore {name}\n"); s.p.stdin.flush(); return s.p.stdout.readline().strip()
    def peek(s,a,l): return s.cmd(f"peek {a:#x} {l}")
    def poke(s,a,v,b=4): return s.cmd(f"poke {a:#x} {v:#x} {b}")
    def script_prefix(s,path,upto):
        L=[]
        for l in open(path):
            if l.startswith('#') or not l.strip(): continue
            w=l.split(); L.append((int(w[0]),int(w[1],16) if False else int(w[1]),[int(x) for x in w[2:]]))
        # lines: frame keys [x y], held until next line
        L=[x for x in L if x[0]<upto]
        for i,(f,k,xy) in enumerate(L):
            nxt=L[i+1][0] if i+1<len(L) else upto
            n=nxt-f
            if f>s.frame: s.run(f-s.frame)
            n=nxt-s.frame
            if n>0: s.run(n,k,tuple(xy) if xy else None)
    def close(s):
        try: s.p.stdin.write("quit\n"); s.p.stdin.flush()
        except Exception: pass
