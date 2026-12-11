import socket,sys
NAME='ph'
def use(n):
    global NAME; NAME=n
def c(cmd):
    s=socket.socket(socket.AF_UNIX); s.connect(f"/tmp/atk/{NAME}.sock"); s.sendall((cmd.strip()+"\n").encode())
    r=b""
    while not r.endswith(b"\n"):
        x=s.recv(1<<20)
        if not x: break
        r+=x
    return r.decode().strip()
def run(n,k=0,t=None): return c(f"run {n} 0x{k:x}"+(f" {t[0]} {t[1]}" if t else ""))
def tap(x,y,n=6,after=30): run(n,0,(x,y)); return run(after,0)
def pad(n,lx=0,ly=0,held='',k=0): return c(f"pad {n} 0x{k:x} {lx} {ly} {held}")
def shot(p): return c("shot "+p)
def peek(a,l): return c(f"peek {a:#x} {l}")
def u32(a): return int.from_bytes(bytes.fromhex(peek(a,4)),'little')
def u16(a): return int.from_bytes(bytes.fromhex(peek(a,2)),'little')
def s16(a):
    v=u16(a); return v-65536 if v>=32768 else v
def poke(a,v,b=4): return c(f"poke {a:#x} {v:#x} {b}")
def walk(seq,tag):
    import subprocess
    ps=[]
    for i,(k,n) in enumerate(seq):
        run(n,k); p=f'/tmp/atk/{tag}{i}.png'; shot(p); ps.append(p)
    subprocess.run(['python3','/tmp/atk/mont.py',f'/tmp/atk/m_{tag}.png']+ps)
