import socket,os,sys,subprocess
name,binary,rom,sav,boot=sys.argv[1:6]
e=dict(os.environ,NDS_INTERACTIVE="1",NDS_ROM=rom,NDS_SAVE=sav)
p=subprocess.Popen([binary,"--headless","1","--no-audio"],stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=open(f"/tmp/atk/{name}.err","w"),text=True,env=e)
def cmd(l):
    p.stdin.write(l+"\n");p.stdin.flush(); return p.stdout.readline().strip()
exec(open(boot).read())   # boot script may use cmd()
print("boot done",flush=True)
path=f"/tmp/atk/{name}.sock"
if os.path.exists(path): os.unlink(path)
s=socket.socket(socket.AF_UNIX); s.bind(path); s.listen(1)
while True:
    c,_=s.accept()
    try:
        l=c.makefile().readline().strip()
        if l=="exit": p.stdin.write("quit\n");p.stdin.flush();c.sendall(b"bye\n");break
        c.sendall(cmd(l).encode()+b"\n")
    except Exception as ex: print("err",ex,flush=True)
    c.close()
