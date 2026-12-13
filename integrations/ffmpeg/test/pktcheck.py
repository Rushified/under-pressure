import struct,sys,subprocess
def adler(d):
    a,b=0,0
    for i in range(0,len(d),4000):
        for x in d[i:i+4000]:
            a+=x; b+=a
        a%=65521; b%=65521
    return (b<<16)|a
path,mode=sys.argv[1],sys.argv[2]
b=open(path,'rb').read()
hl=struct.unpack_from('<I',b,8)[0]
(sr,fmt,prof,ch,fs,fps,total,nseg,rm,ra,rb,rp,nb)=struct.unpack_from('<IBBHIIQIBHHBI',b,12)
p=12+struct.calcsize('<IBBHIIQIBHHBI')
br=[]
for i in range(nb):
    k,l,c,pa,n=struct.unpack_from('<BBHHB',b,p); p+=7; br.append((k,c)); p+=n
# index
np_,=struct.unpack_from('<H',b,p); p+=2
for i in range(np_):
    n=b[p]; p+=1+n; k,=struct.unpack_from('<H',b,p); p+=2+2*k
p+=16; assert p==hl,(p,hl)
idx=[]; q=hl
for s in range(nseg):
    off,=struct.unpack_from('<Q',b,q); q+=8; e=[]
    for i in range(nb): e.append(struct.unpack_from('<II',b,q)); q+=8
    idx.append((off,e))
sel=[-1] if mode=='stereo_root' else list(range(ch))
need=set()
for c in sel:
    if c<0 or (rm==1 and c in(ra,rb)): need.add(0)
    else: need.update(i for i,(k,cc) in enumerate(br) if k==1 and cc==c)
if rp and any(c>=0 for c in sel): need.add(0)
seg=fs*fps; exp=[]
for s,(off,e) in enumerate(idx):
    cnt=min(seg,total-s*seg); pk=struct.pack('<BBHII',1,0,len(sel),s,cnt)+b''.join(struct.pack('<H',c&0xffff) for c in sel)+struct.pack('<H',len(need))
    o=off
    for i in range(nb):
        l,cs=e[i]
        if i in need: pk+=struct.pack('<HII',i,l,cs)+b[o:o+l]
        o+=l
    exp.append((len(pk),adler(pk)))
out=subprocess.run(['/tmp/ffdev/ffmpeg-7.1/ffmpeg','-v','error','-upa_output','packet','-upa_mode',mode,'-i',path,'-c','copy','-f','framecrc','-'],capture_output=True,text=True).stdout
got=[(int(l.split(',')[4]),int(l.split(',')[5],16)) for l in out.splitlines() if not l.startswith('#')]
print(path,mode,'packets',len(got),'match' if got==exp else 'MISMATCH')
