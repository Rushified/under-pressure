#!/usr/bin/env python3
# Synthesize a 12 s, 12-channel 24-bit/48 kHz spatial demo: 7.1 bed (pads/bass) + 4 orbiting melodic objects, with 100 Hz spatial leaves.
import sys, struct, json, numpy as np
out=sys.argv[1]; meta=sys.argv[2]
SR=48000; DUR=12.0; N=int(SR*DUR); t=np.arange(N)/SR; rng=np.random.default_rng(7)
bpm=80; beat=60/bpm
def mtof(m): return 440*2**((m-69)/12)
chords=[[48,55,64,71],[45,52,60,67],[41,48,57,64],[43,50,59,62]]  # Cmaj7 Am7 Fmaj7 G6 (3 s each)
def env(n,a,d,s=0.0,r=None):
    e=np.ones(n); A=int(a*SR); e[:A]=np.linspace(0,1,A) if A>0 else 1
    k=np.arange(n-A); e[A:]=s+(1-s)*np.exp(-k/(d*SR)); return e
def place(buf,start,sig):
    a=int(start*SR); b=min(N,a+len(sig)); 
    if a<N: buf[a:b]+=sig[:b-a]
def tone(f,n,partials=((1,1),),phase=0):
    tt=np.arange(n)/SR; return sum(g*np.sin(2*np.pi*f*h*tt+phase*h) for h,g in partials)
C=12; X=np.zeros((C,N))
bedaz=[30,-30,0,0,90,-90,135,-135]; bedn=["L","R","C","LFE","Lss","Rss","Lrs","Rrs"]
# pads: each chord tone on bed speakers with slow attack, light chorus
for ci,ch in enumerate(chords):
    st=ci*3.0; n=int(3.6*SR); e=np.minimum(env(n,0.8,6.0,0.6), np.clip((3.6-np.arange(n)/SR)/0.6,0,1))
    for k,m in enumerate(ch):
        f=mtof(m+12)
        for spk,det in ((0,-0.15),(1,0.15),(4,-0.3),(5,0.3),(6,0.1),(7,-0.1)):
            g=0.055 if spk<2 else 0.04
            sig=tone(f*(1+det/100*(k+1)),n,((1,1),(2,0.25),(3,0.08)),phase=rng.uniform(0,6.3))*e*g
            place(X[spk],st,sig)
    # bass on C (soft) and LFE
    n=int(3.0*SR); f=mtof(ch[0]-12); e=env(n,0.02,1.4,0.35)*np.clip((3.0-np.arange(n)/SR)/0.2,0,1)
    place(X[2],st,tone(f,n,((1,1),(2,0.35),(3,0.1)))*e*0.16)
    place(X[3],st,tone(f/2 if f>60 else f,n)*e*0.22)
# objects
def bell(f,n): tt=np.arange(n)/SR; return (np.sin(2*np.pi*f*tt)+0.45*np.sin(2*np.pi*f*2.76*tt)*np.exp(-tt*6)+0.2*np.sin(2*np.pi*f*5.4*tt)*np.exp(-tt*10))*np.exp(-tt*2.8)
def flute(f,n):
    tt=np.arange(n)/SR; vib=1+0.004*np.sin(2*np.pi*5.2*tt)*np.clip(tt/0.3,0,1)
    ph=2*np.cumsum(np.pi*f*vib)/SR; s=np.sin(ph)+0.3*np.sin(2*ph)+0.1*np.sin(3*ph)
    return s*env(n,0.08,0.9,0.7)*np.clip((n/SR-tt)/0.12,0,1)
def pluck(f,n):  # Karplus-Strong
    p=max(2,int(SR/f)); buf=rng.uniform(-1,1,p); y=np.zeros(n)
    for i in range(n): y[i]=buf[i%p]; buf[i%p]=0.996*0.5*(buf[i%p]+buf[(i+1)%p])
    return y*0.8
def chime(f,n): tt=np.arange(n)/SR; return (np.sin(2*np.pi*f*tt)+0.3*np.sin(2*np.pi*f*3.01*tt))*np.exp(-tt*1.6)
# obj0: bell arpeggio (8th notes)
for i in range(int(DUR/(beat/2))-1):
    ch=chords[min(3,int(i*beat/2/3.0))]; m=ch[[0,1,2,3,2,1][i%6]]+24
    place(X[8],i*beat/2,bell(mtof(m),int(1.2*SR))*0.17)
# obj1: flute melody
mel=[(0,76,1.5),(1.5,74,0.75),(2.25,72,0.75),(3,72,1.5),(4.5,71,0.75),(5.25,69,0.75),(6,69,1.0),(7,72,1.0),(8,76,1.0),(9,74,1.5),(10.5,71,1.4)]
for st,m,d in mel: place(X[9],st,flute(mtof(m),int(d*SR))*0.13)
# obj2: pluck ostinato (quarter notes, root+5th)
for i in range(int(DUR/beat)):
    ch=chords[min(3,int(i*beat/3.0))]; m=ch[i%2]+12
    place(X[10],i*beat,pluck(mtof(m),int(1.0*SR))*0.22)
# obj3: high chimes every 1.5 s
for i,m in enumerate([88,91,86,89,88,84,86,83]): place(X[11],i*1.5+0.37,chime(mtof(m),int(1.4*SR))*0.07)
# fades + quantize
F=int(0.05*SR); ramp=0.5-0.5*np.cos(np.linspace(0,np.pi,F)); X[:,:F]*=ramp; X[:,-int(0.8*SR):]*=np.linspace(1,0,int(0.8*SR))**2
pk=np.abs(X).max(); X*=0.6/pk
# no added noise floor: keep the synthetic demo compact
v=np.clip(np.round(X*8388608),-8388608,8388607).astype('<i4')
pcm=v.T.copy().view(np.uint8).reshape(N,C,4)[:,:,:3].tobytes()
fmt=struct.pack('<HHIIHH',1,C,SR,SR*C*3,C*3,24)
open(out,'wb').write(b'RIFF'+struct.pack('<I',4+8+16+8+len(pcm))+b'WAVE'+b'fmt '+struct.pack('<I',16)+fmt+b'data'+struct.pack('<I',len(pcm))+pcm)
# spatial leaves @100 Hz
nf=int(DUR*100); ft=np.arange(nf)/100.0
def wrap(a): return ((a+180)%360)-180
objs=[]
paths=[("Bell arpeggio","melodic",wrap(90-30*ft),15+5*np.sin(2*np.pi*ft/6),1.0+0*ft),
       ("Flute melody","lead",wrap(-20+18*ft),5+0*ft,1.2+0.2*np.sin(2*np.pi*ft/4)),
       ("Pluck ostinato","rhythm",wrap(180*np.sin(2*np.pi*ft/12)),0*ft,0.9+0.3*np.cos(2*np.pi*ft/6)),
       ("High chimes","sparkle",wrap(-60*ft+45),40+15*np.sin(2*np.pi*ft/3),1.5+0*ft)]
for k,(nm,cls,az,el,dist) in enumerate(paths):
    objs.append(dict(channel=8+k,id=k,name=nm,cls=cls,azimuth_deg=[round(float(x),2) for x in az],elevation_deg=[round(float(x),2) for x in el],
        distance_m=[round(float(x),3) for x in dist],gain_linear=[1.0 if True else 0 for _ in ft]))
for o in objs: o["gain_linear"]=[round(float(g),3) for g in np.clip(0.85+0.15*np.sin(2*np.pi*ft/5+o["id"]),0,1)]
json.dump(dict(format=dict(sample_rate=SR,bit_depth=24,channels=C,duration_s=DUR,channel_layout="ch0-7 = 7.1 bed (static), ch8-11 = 4 orbiting objects"),
  metadata_frame_rate_hz=100,frames=nf,
  bed=[dict(channel=i,name=bedn[i],azimuth=bedaz[i],elevation=0,lfe=(i==3)) for i in range(8)],objects=objs),open(meta,'w'),separators=(',',':'))
print("peak scale",0.6/pk,"written")
