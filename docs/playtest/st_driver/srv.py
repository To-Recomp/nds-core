import socket,os,sys,subprocess
sav=sys.argv[1]
ROM="/mnt/library/games/The Legend of Zelda/Spirit Tracks/DS/USA/The_Legend_of_Zelda_Spirit_Tracks_USA_READNFO_NDS-XPA.nds"
e=dict(os.environ,NDS_INTERACTIVE="1")
p=subprocess.Popen(["/tmp/target_st2/release/nds-run",ROM,"--headless","--no-audio","--save",sav],stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=open("/tmp/st2/err.log","w"),text=True,env=e)
path="/tmp/st2/sock"
if os.path.exists(path): os.unlink(path)
s=socket.socket(socket.AF_UNIX); s.bind(path); s.listen(1)
while True:
    c,_=s.accept()
    l=c.makefile().readline().strip()
    if l=="exit": p.stdin.write("quit\n");p.stdin.flush();c.sendall(b"bye\n");break
    p.stdin.write(l+"\n");p.stdin.flush()
    c.sendall((p.stdout.readline()).encode()); c.close()
