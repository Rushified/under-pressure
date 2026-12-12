#!/usr/bin/env python3
# Cut a musical excerpt from the 11-ch 24/96 WTC studio master, with 50 ms fades. Writes 24-bit WAV + bed spatial JSON.
import sys, struct, json, numpy as np
SRC="/workspace/under-pressure/corpus/wtc_f14_11ch_24_96.wav"; out=sys.argv[1]; meta=sys.argv[2]; dur=float(sys.argv[3])
SR=96000; CH=11
b=open(SRC,'rb').read(4096); i=12; doff=None
while i<len(b)-8:
    cid=b[i:i+4]; sz=struct.unpack('<I',b[i+4:i+8])[0]
    if cid==b'data': doff=i+8; break
    i+=8+sz+(sz&1)
raw=np.memmap(SRC,dtype=np.uint8,mode='r',offset=doff)
nfr=len(raw)//(CH*3)
def read(a,n):
    x=np.asarray(raw[a*CH*3:(a+n)*CH*3]).reshape(n,CH,3).astype(np.int32)
    v=x[:,:,0]|(x[:,:,1]<<8)|(x[:,:,2]<<16); v=np.where(v>=1<<23,v-(1<<24),v); return v
# per-second RMS of main pair; pick the window with highest *minimum* 1 s RMS (continuous lush playing)
secs=nfr//SR; rms=np.array([np.sqrt(np.mean(read(s*SR,SR)[:,0:2].astype(np.float64)**2)) for s in range(secs)])
w=int(np.ceil(dur)); best=max(range(5,secs-w-1),key=lambda s:rms[s:s+w].min()+0.3*rms[s:s+w].mean())
N=int(dur*SR); x=read(best*SR,N).astype(np.float64)
F=int(0.05*SR); ramp=0.5-0.5*np.cos(np.linspace(0,np.pi,F))
x[:F]*=ramp[:,None]; x[-F:]*=ramp[::-1][:,None]
v=np.clip(np.round(x),-8388608,8388607).astype(np.int32)
print("start_s",best,"dur",dur,"peak_dbfs",round(20*np.log10(np.abs(v).max()/8388608),2))
pcm=v.astype('<i4').view(np.uint8).reshape(N,CH,4)[:,:,:3].tobytes()
fmt=struct.pack('<HHIIHH',1,CH,SR,SR*CH*3,CH*3,24)
open(out,'wb').write(b'RIFF'+struct.pack('<I',4+8+16+8+len(pcm))+b'WAVE'+b'fmt '+struct.pack('<I',16)+fmt+b'data'+struct.pack('<I',len(pcm))+pcm)
names=["Main 1 L (DPA 4006)","Main 1 R (DPA 4006)","Main 2 L (Neumann M50)","Main 2 R (Neumann M50)","Surround L (M50)","Surround R (M50)","Surround C (M50)","Tail L (TLM50)","Tail R (TLM50)","ORTF L (U67)","ORTF R (U67)"]
az=[30,-30,45,-45,110,-110,0,150,-150,60,-60]
json.dump(dict(title="Kimiko Ishizaka - The Open Well-Tempered Clavier (Public Domain), Teldex Studio Berlin, 11 mic master",
  excerpt_start_s=int(best),excerpt_dur_s=dur,
  bed=[dict(channel=c,name=names[c],azimuth=az[c],elevation=0,lfe=False) for c in range(CH)]),open(meta,'w'),separators=(',',':'))
