import socket
from PIL import Image
def c(cmd):
    s=socket.socket(socket.AF_UNIX); s.connect("/tmp/st2/sock"); s.sendall((cmd.strip()+"\n").encode())
    r=b""
    while not r.endswith(b"\n"):
        x=s.recv(1<<20)
        if not x: break
        r+=x
    return r.decode().strip()
def run(n,k=0,t=None): return c(f"run {n} 0x{k:x}"+(f" {t[0]} {t[1]}" if t else ""))
def tap(x,y,n=6,after=40): run(n,0,(x,y)); run(after,0)
def mash(cycles,per=36,k=1):
    for _ in range(cycles): run(4,k); run(per,0)
def shot(p="/tmp/st2/z.png"): c("shot "+p)
def montage(paths,out="/tmp/st2/m.png",cols=4):
    rows=(len(paths)+cols-1)//cols
    im=Image.new('RGB',(256*cols,384*rows))
    for i,f in enumerate(paths): im.paste(Image.open(f),((i%cols)*256,(i//cols)*384))
    im.save(out)
def hold(x,y,n,step=None): return run(n,0,(x,y))
