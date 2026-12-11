def run(n,k=0,t=None): return cmd(f"run {n} 0x{k:x}"+(f" {t[0]} {t[1]}" if t else ""))
def tap(x,y,n=8,after=30): run(n,0,(x,y)); run(after)
run(4600); tap(128,96,8,400); tap(128,96,8,300)
tap(128,58,8,200); tap(205,177,8,200)
tap(130,80,8,0)
for i in range(45):
    run(20)
    for a,v in ((0x21ba604,0x13),(0x21ba678,1),(0x21ba679,1),(0x21ba67c,10),(0x21ba67d,10),(0x21ba67a,1),(0x21ba67b,1)): cmd(f'poke {a:#x} {v} 1')
cmd('snap atk_mp3'); cmd('shot /tmp/atk/mp3.png')
