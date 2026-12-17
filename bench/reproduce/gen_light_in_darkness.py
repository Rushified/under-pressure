
import numpy as np, scipy.signal as ss, json, time, struct
from scipy.io import wavfile
t_start=time.time()
SR=192000; DUR=90.0; N=int(SR*DUR); NCH=13
import os
OUT=os.path.dirname(os.path.abspath(__file__))  # expects src_vox/ next to this script
rng=np.random.default_rng(20261213)
bus=np.zeros((NCH,N),np.float32)
lfe1=np.zeros(N,np.float32); lfe2=np.zeros(N,np.float32)
def log(*a): print(f'[{time.time()-t_start:6.1f}s]',*a,flush=True)
def m2f(m): return 440.0*2**((m-69)/12)
def T(s): return int(round(s*SR))
def _add(arr,sig,t0,g):
    i0=T(t0)
    if i0<0: sig=sig[-i0:]; i0=0
    n=min(len(sig),arr.shape[-1]-i0)
    if n>0: arr[i0:i0+n]+=(np.asarray(sig[:n])*g).astype(np.float32)
def add(ch,sig,t0,g=1.0): _add(bus[ch],sig,t0,g)
def place(sig,t0,gains):
    for c,g in gains.items(): add(c,sig,t0,g)
L_,R_,C_,LF1,LF2,LS,RS,LRS,RRS,LTF,RTF,LTR,RTR=range(13)
EAR=[(C_,0.),(L_,30.),(LS,90.),(LRS,150.),(RRS,-150.),(RS,-90.),(R_,-30.)]
HGT=[(LTF,45.),(LTR,135.),(RTR,-135.),(RTF,-45.)]
def ring_gains(az,ring):
    az=np.mod(az,360.0)
    rs=sorted([(c,a%360) for c,a in ring],key=lambda x:x[1]); k=len(rs)
    out={c:np.zeros(az.shape,np.float32) for c,_ in rs}
    for i in range(k):
        c1,a1=rs[i]; c2,a2=rs[(i+1)%k]; span=(a2-a1)%360
        d=(az-a1)%360; m=d<span; x=np.where(m,d/span,0)
        out[c1]+=np.where(m,np.cos(x*np.pi/2),0).astype(np.float32); out[c2]+=np.where(m,np.sin(x*np.pi/2),0).astype(np.float32)
    return out
def pan_ring(sig,t0,az,ring,g=1.0):
    for c,gg in ring_gains(np.asarray(az,float),ring).items(): add(c,sig*gg,t0,g)
def lp(x,fc,o=4): return ss.sosfilt(ss.butter(o,fc,'low',fs=SR,output='sos'),x)
def hp(x,fc,o=2): return ss.sosfilt(ss.butter(o,fc,'high',fs=SR,output='sos'),x)
def bp(x,lo,hi,o=2): return ss.sosfilt(ss.butter(o,[lo,hi],'band',fs=SR,output='sos'),x)
def peq(x,f0,gdb,q=1.0):
    A=10**(gdb/40); w=2*np.pi*f0/SR; al=np.sin(w)/(2*q)
    b=np.array([1+al*A,-2*np.cos(w),1-al*A]); a=np.array([1+al/A,-2*np.cos(w),1-al/A])
    return ss.lfilter(b/a[0],a/a[0],x)
def nrm(x): return x/(np.max(np.abs(x))+1e-12)
def fade(x,a=0.002,r=0.01):
    na=min(len(x),T(a)); nr=min(len(x),T(r))
    if na>0: x[:na]*=np.linspace(0,1,na)
    if nr>0: x[-nr:]*=np.linspace(1,0,nr)
    return x
class Trk:
    def __init__(s,t0,t1): s.t0=t0; s.b=np.zeros(T(t1-t0))
    def put(s,t,sig,g=1.0):
        i0=T(t-s.t0)
        if i0<0: sig=sig[-i0:]; i0=0
        n=min(len(sig),len(s.b)-i0)
        if n>0: s.b[i0:i0+n]+=sig[:n]*g
    def tv(s): return np.arange(len(s.b))/SR+s.t0
# ---------- instruments ----------
def ks(f,dur,t60=2.0,bright=0.6,damp=0.12,pick=0.13,seed=None):
    r=np.random.default_rng(seed); P=SR/f; Nd=max(3,int(round(P)))
    Lt=T(dur); Lb=Lt+Nd+2; y=np.zeros(Lb)
    ex=r.uniform(-1,1,Nd); a=1-bright; ex=ss.lfilter([1-a],[1,-a],ex)
    pd=max(1,int(pick*Nd)); ex=ex-np.concatenate([np.zeros(pd),ex[:-pd]]); ex-=ex.mean()
    y[2:Nd+2]=ex; g=10**(-3*P/(SR*t60)); c=damp; s=Nd+2; B=Nd-1
    while s<Lb:
        e=min(s+B,Lb)
        y[s:e]=g*(c*y[s-Nd+1:e-Nd+1]+(1-2*c)*y[s-Nd:e-Nd]+c*y[s-Nd-1:e-Nd-1]); s=e
    y=y[2:Lt+2]/(np.max(np.abs(ex))+1e-9)
    return fade(y,0.0005,0.012)
def gamp(x,drive=8,tone=4200,bias=0.12):
    x=hp(x,90); x=peq(x,800,6,0.7)
    y=np.tanh(drive*x+bias)-np.tanh(bias); y=np.tanh(1.6*y)
    y=lp(y,tone,4); y=peq(y,110,3,0.8); y=peq(y,450,-4,1); y=peq(y,2200,3,1.2); y=hp(y,80)
    return y
def kick(f0=150,f1=46,dur=0.55,tp=0.035,ta=0.28,click=0.35):
    Lk=T(dur); t=np.arange(Lk)/SR; f=f1+(f0-f1)*np.exp(-t/tp)
    y=np.sin(2*np.pi*np.cumsum(f)/SR)*np.exp(-t/ta)+hp(rng.standard_normal(Lk),1500)*np.exp(-t/0.004)*click
    return fade(np.tanh(1.6*y),0.0008,0.02)
def snare(dur=0.45,tone=190,tn=0.13,tt=0.06,bright=7500):
    Ls=T(dur); t=np.arange(Ls)/SR
    n=nrm(bp(rng.standard_normal(Ls),1100,bright))*np.exp(-t/tn)
    tc=(np.sin(2*np.pi*tone*t)+0.5*np.sin(2*np.pi*tone*1.61*t))*np.exp(-t/tt)
    return fade(0.8*n+0.6*tc,0.0005,0.02)
MET=[205.3,304.4,369.6,522.7,540.0,800.0]
def metal(dur,tau,hpf=7000,noise=0.5):
    Lm=T(dur); t=np.arange(Lm)/SR
    m=sum(np.sign(np.sin(2*np.pi*f*t+k)) for k,f in enumerate(MET))
    m=hp(m,hpf,4)+noise*hp(rng.standard_normal(Lm),hpf+1000,4)
    return fade(nrm(m)*np.exp(-t/tau),0.0003,0.01)
def crash(): return nrm(metal(3.0,0.9,4500,1.2)+0.4*bp(rng.standard_normal(T(3.0)),3000,12000)*np.exp(-np.arange(T(3.0))/SR/0.7))
def ride(vel=1.0):
    Lr=T(1.6); t=np.arange(Lr)/SR
    y=sum(a*np.sin(2*np.pi*f*t+rng.uniform(0,6))*np.exp(-t/d) for f,a,d in [(415,0.5,1.0),(1088,0.7,0.8),(2175,0.6,0.6),(3410,0.5,0.5),(5130,0.4,0.35),(6720,0.3,0.25)])
    y+=0.6*hp(rng.standard_normal(Lr),6000,2)*np.exp(-t/0.012)+0.25*hp(rng.standard_normal(Lr),5000)*np.exp(-t/0.4)
    return fade(nrm(y)*vel,0.0003,0.05)
def clap():
    Lc=T(0.5); t=np.arange(Lc)/SR; env=np.zeros(Lc)
    for k,o in enumerate([0,0.011,0.022,0.031]):
        i=T(o); env[i:]+=np.exp(-(t[:Lc-i])/(0.006 if k<3 else 0.14))
    return fade(nrm(bp(rng.standard_normal(Lc),900,3200)*env),0.0003,0.02)
def tom(f0=200,f1=130): return kick(f0,f1,0.6,0.08,0.3,0.15)
def saw(f,Ls,ph0=0.0):
    dt=f/SR; t=(ph0+dt*np.arange(Ls))%1.0; y=2*t-1
    m=t<dt; x=t[m]/dt; y[m]-=(x+x-x*x-1)
    m=t>1-dt; x=(t[m]-1)/dt; y[m]-=(x*x+x+x+1)
    return y
DRAW=[(0.5,0.8),(1,1.0),(1.5,0.6),(2,0.7),(3,0.3),(4,0.3),(6,0.15),(8,0.1)]
def organ(notes,dur):
    Lo=T(dur); t=np.arange(Lo)/SR; y=np.zeros(Lo)
    for m in notes:
        f=m2f(m)
        for r,a in DRAW: y+=a*np.sin(2*np.pi*f*r*t+rng.uniform(0,6))
    return fade(np.tanh(0.25*y),0.02,0.12)
def rhodes(f,dur,vel=0.7):
    Lr=T(dur+1.5); t=np.arange(Lr)/SR
    I=2.4*vel*np.exp(-t/0.25)+0.35
    y=np.sin(2*np.pi*f*t+I*np.sin(2*np.pi*f*t))+0.22*vel*np.sin(2*np.pi*f*7.0*t)*np.exp(-t/0.03)
    env=np.exp(-t/(2.2 if f<300 else 1.5)); env*=np.where(t>dur,np.exp(-(t-dur)/0.18),1.0)
    return fade(y*env*vel,0.002,0.02)
def ir(t60,length,seed,lpf=8000,pre=0.02):
    r=np.random.default_rng(seed); Li=T(length); t=np.arange(Li)/SR
    n=r.standard_normal(Li)*np.exp(-6.91*t/t60); a=lp(n,lpf,2); b=lp(n,lpf/5,2)
    w=np.minimum(1,t/(t60*0.5)); n=a*(1-w)+b*w; n=hp(n,60)
    n=np.concatenate([np.zeros(T(pre)),n]); n[T(pre):T(pre)+T(0.004)]*=np.linspace(0,1,T(0.004))
    return (n/np.sqrt(np.sum(n**2))).astype(np.float32)
def reverb(send_trk,t60,length,pre,lpf,gains,seed0,g=1.0,l2=0.0):
    x=send_trk.b.astype(np.float32)
    for k,(c,gc) in enumerate(gains.items()):
        y=ss.oaconvolve(x,ir(t60,length,seed0+k,lpf,pre))[:len(x)]
        add(c,y,send_trk.t0,gc*g)
        if k==0 and l2>0: _add(lfe2,y,send_trk.t0,l2*g)
def sidechain(tv,depth=0.7,rel=0.11,start=30.0,end=58.0):
    ph=np.mod(tv-start,0.5); e=1-depth*np.exp(-ph/rel)*np.minimum(1,ph/0.004+0.0)
    e=np.where(ph<0.004,1-depth*ph/0.004,e)
    return np.where((tv>=start)&(tv<end),e,1.0)
def sweep_lp(x,tv,cut_fn,cuts=(250,500,1000,2000,4000,8000,16000,40000)):
    c=np.log2(np.clip(cut_fn(tv),cuts[0],cuts[-1])); lc=np.log2(np.array(cuts,float))
    out=np.zeros(len(x))
    for i,fc in enumerate(cuts):
        w=np.interp(c,lc,np.eye(len(cuts))[i])
        if np.any(w>0): out+=(lp(x,fc,2) if fc<40000 else x)*w
    return out
RS_GAINS={L_:0.22,R_:0.22,LS:0.5,RS:0.5,LRS:0.45,RRS:0.45,LTF:0.4,RTF:0.4,LTR:0.38,RTR:0.38}
CATH={LTF:0.62,RTF:0.62,LTR:0.6,RTR:0.6,LRS:0.5,RRS:0.5,LS:0.35,RS:0.35,L_:0.18,R_:0.18}
CLUB={LS:0.45,RS:0.45,LRS:0.45,RRS:0.45,LTF:0.36,RTF:0.36,LTR:0.34,RTR:0.34,L_:0.25,R_:0.25}
# =================== SECTION 1: CLASSIC ROCK 0-30 ===================
log('rock')
room=Trk(0,35); cath=Trk(25,68); club=Trk(56,90)
CH={'Em':(40,47,52),'C':(48,55,60),'G':(43,50,55),'D':(50,57,62)}
BASS={'Em':28,'C':36,'G':31,'D':38}
ORG={'Em':(52,55,59,64),'C':(48,55,60,64),'G':(50,55,59,62),'D':(50,54,57,62)}
prog=['Em','C','G','D']
def rock_chord(b): return 'Em' if b<2 or b>=14 else prog[(b-2)%4]
# spark strike at 0.25s (match/flint) into heights + C
Lsp=T(1.2); tt=np.arange(Lsp)/SR
spark=hp(rng.standard_normal(Lsp),2500,2)*(np.exp(-tt/0.02)+0.25*np.exp(-tt/0.35))*(rng.random(Lsp)<0.08+0.9*np.exp(-tt/0.05))
spark=nrm(spark)
place(spark,0.25,{C_:0.25,LTF:0.35,RTF:0.3,L_:0.1,R_:0.1}); room.put(0.25,spark,0.15)
gL=Trk(0,34); gR=Trk(0,34); bass=Trk(0,34); lead=Trk(0,34); riff=Trk(0,6); org=Trk(0,34)
riffA=[(0,40),(0.5,40),(1,43),(1.5,45),(2,47),(2.5,45),(3,43),(3.5,40)]
riffB=[(0,40),(0.5,40),(1,43),(1.5,45),(2,50),(2.5,47),(3,45),(3.5,43)]
for b,rf in [(0,riffA),(1,riffB)]:
    for bt,m in rf: riff.put(2*b+bt*0.5,ks(m2f(m),0.55,1.2,0.65,seed=b*100+int(bt*2)),0.8+0.2*(bt==0))
for b in range(2,15):
    ch=rock_chord(b); t0=2*b
    if b==14:
        for side,trk in [(0,gL),(1,gR)]:
            for m in CH['Em']: trk.put(28.0+0.004*side,ks(m2f(m),5.5,6.0,0.7,seed=9000+m+side),1.0)
        continue
    pat=[(0,0.75,1.0,False),(0.75,0.25,0.9,False),(1.0,0.25,0.7,True),(1.25,0.25,0.7,True),(1.5,0.5,0.95,False),(2.5,0.25,0.7,True),(3.0,0.5,0.9,False),(3.5,0.5,0.85,False)]
    for side,trk in [(0,gL),(1,gR)]:
        for bt,du,v,mute in pat:
            jit=rng.normal(0,0.003)+0.006*side
            for k,m in enumerate(CH[ch]):
                note=ks(m2f(m),du*0.5+(0.02 if mute else 0.08),0.12 if mute else 3.0,0.4 if mute else 0.7,seed=int(1e5*rng.random()))
                trk.put(t0+bt*0.5+jit+k*0.004,note,v*(0.9 if mute else 1.0))
    bn=BASS[ch]
    for e8 in range(8):
        m=bn if not (e8==7 and b%2==1) else bn+7
        x=ks(m2f(m),0.5,1.0,0.5,0.15,seed=b*31+e8); t=np.arange(len(x))/SR
        x=x+0.8*np.sin(2*np.pi*m2f(m)*t)*np.exp(-t/0.35)
        bass.put(t0+e8*0.5*0.5*2/2*1.0 if False else t0+e8*0.25,fade(x[:T(0.26)],0.002,0.02),0.9 if e8%2==0 else 0.75)
LEAD={6:[(0,64,1),(1,67,0.5),(1.5,69,0.5),(2,71,1.5),(3.5,69,0.5)],7:[(0,67,1),(1,64,1),(2,67,0.5),(2.5,64,0.5),(3,62,1)],
 8:[(0,62,0.5),(0.5,64,0.5),(1,67,1),(2,71,1),(3,74,1)],9:[(0,74,1.5),(1.5,72,0.5),(2,71,1),(3,69,1)],
 10:[(0,71,0.5),(0.5,74,0.5),(1,76,2),(3,74,0.5),(3.5,71,0.5)],11:[(0,72,1),(1,71,1),(2,67,1),(3,64,1)],
 12:[(0,67,0.5),(0.5,71,0.5),(1,74,1),(2,76,1),(3,79,1)],13:[(0,78,1),(1,76,1),(2,74,1),(3,71,1)]}
for b,ns in LEAD.items():
    for bt,m,du in ns: lead.put(2*b+bt*0.5,ks(m2f(m),du*0.5+0.12,2.5,0.75,seed=b*7+m),0.9)
for b in range(0,15):
    ch=rock_chord(b); dur=2.08 if b<14 else 3.5
    org.put(2*b,organ(ORG[ch],dur),1.0 if b>1 else 0.5+0.25*b)
og=org.b.copy(); og[:T(4)]*=np.linspace(0,1,T(4))**2
gLb=gamp(gL.b,9); gRb=gamp(gR.b,9.5); rfb=gamp(riff.b,4,3000); ldb=gamp(lead.b,6,5200)
bassb=np.tanh(1.5*bass.b); bassb=lp(bassb,2500,2)
ogn=nrm(og)
# guitar hold + feedback fade
tv=gL.tv(); hold=np.where(tv<29.5,1.0,np.clip(1-(tv-29.5)/3.0,0,1))
place(gLb*hold,0,{L_:0.44,LS:0.09}); place(gRb*hold,0,{R_:0.44,RS:0.09})
place(rfb,0,{L_:0.28,C_:0.12,R_:0.08}); place(ldb,0,{C_:0.26,L_:0.08,R_:0.08}); add(LRS,ldb,0.375,0.05); add(RRS,ldb,0.25,0.05)
place(bassb,0,{C_:0.45,L_:0.12,R_:0.12}); _add(lfe1,bassb,0,0.6)
room.put(0,gLb*hold,0.12); room.put(0,gRb*hold,0.12); room.put(0,rfb,0.2); room.put(0,ldb,0.18)
# rotary organ
tv=org.tv(); rate=0.75+0.35*(tv>8)
phs=2*np.pi*np.cumsum(rate)/SR
for k,c in enumerate([LS,LTF,RTF,RS]):
    add(c,ogn*(0.55+0.45*np.cos(phs+k*np.pi/2)),0,0.12)
_add(lfe2,lp(ogn,120,4),0,0.6)
# drums
K=kick(); S=snare(); H=metal(0.12,0.025); HO=metal(0.5,0.18); CR=crash()
def drum(t,smp,v,g,rs=0.0,l1=0.0,l2=0.0):
    place(smp*v,t,g); 
    if rs: room.put(t,smp,v*rs)
    if l1: _add(lfe1,smp,t,v*l1)
    if l2: _add(lfe2,smp,t,v*l2)
KG={C_:0.45,L_:0.16,R_:0.16}; SG={C_:0.5,L_:0.18,R_:0.22}; HG={R_:0.14,C_:0.06,L_:0.04,RTF:0.04}
for b in range(1,14):
    t0=2*b
    if b==1:
        for bt in [0,2,2.5]: drum(t0+bt*0.5,K,0.6,KG,0.1,0.6,0.2)
        for e in range(6): drum(t0+e*0.25,H,0.4+0.1*(e%2==0),HG)
        for i,(bt,f0) in enumerate([(3,240),(3.25,200),(3.5,160),(3.75,120)]): 
            tm=tom(f0,f0*0.65); drum(t0+bt*0.5,tm,0.6,{L_:0.4-0.1*i,C_:0.3,R_:0.1*i},0.25,0,0.3)
        continue
    for bt in [0,2,2.5]: drum(t0+bt*0.5,K,0.95,KG,0.1,0.7,0.25)
    for bt in [1,3]: drum(t0+bt*0.5,S,0.85,SG,0.45)
    drum(t0+3.75*0.5,S,0.18,SG,0.1)
    for e in range(8):
        if b in (5,9,13) and e==7: drum(t0+e*0.25,HO,0.5,HG,0.1)
        else: drum(t0+e*0.25,H,0.55 if e%2==0 else 0.35,HG,0.05)
    if b in (2,6,10): drum(t0,CR,0.45,{L_:0.3,LTF:0.25,C_:0.1},0.2)
    if b==13:
        for i in range(8): drum(t0+1.0+i*0.125,S,0.4+0.07*i,SG,0.3)
drum(28.0,CR,0.6,{L_:0.25,R_:0.2,LTF:0.25,RTF:0.25},0.3); drum(28.0,K,1.0,KG,0.15,0.8,0.3)
# snare roll build 28-30
t=28.0
while t<29.98:
    step=0.125 if t<29.0 else (0.0625 if t<29.5 else 0.03125)
    v=0.25+0.75*((t-28)/2)**1.5
    drum(t,S,v,{C_:0.35,L_:0.2,R_:0.2,LTF:0.06*v,RTF:0.06*v},0.35); t+=step
# feedback harmonic 27-33.5 swelling into heights
tf=Trk(27,34); tvv=tf.tv()
fr=np.where(tvv<28.6,m2f(64),m2f(71))*(1+0.004*np.sin(2*np.pi*5.5*tvv)*np.clip(tvv-28,0,1))
fr=lp(fr,8,1)
ph=2*np.pi*np.cumsum(fr)/SR
amp_=np.clip((tvv-27)/3.2,0,1)**2*np.clip((33.5-tvv)/2.0,0,1)
fb=np.tanh(2*(np.sin(ph)+0.3*np.sin(2*ph)))*amp_; fb=lp(fb,6000,2)
e=np.clip((tvv-27.5)/3.5,0,1)
place(fb*(1-e),27,{L_:0.12,R_:0.12}); place(fb*e,27,{LTF:0.14,RTF:0.14,LTR:0.11,RTR:0.11}); cath.put(27,fb,0.12)
# riser 26-30
rs_=Trk(26,30); tvv=rs_.tv(); pr=(tvv-26)/4
nz=rng.standard_normal(len(tvv)); riser=sweep_lp(nz,tvv,lambda t:300*2**(6*(t-26)/4))
riser=hp(riser,200)*pr**2.2
sw=saw(1,1)
fs=m2f(52)*2**(2*pr); sv=np.zeros(len(tvv)); ph=np.cumsum(fs)/SR%1
sv=lp(2*ph-1,4000,2)*pr**2*0.5
riser=nrm(riser+sv); riser=fade(riser,0.01,0.006)
az=360*(pr*2+pr**2*3)
pan_ring(riser,26,az,HGT,0.16); place(riser,26,{L_:0.06,R_:0.06}); cath.put(26,riser,0.1)
del gL,gR,gLb,gRb,riff,lead,org,og,ogn
log('rock reverb')
reverb(room,1.3,2.2,0.012,7000,RS_GAINS,100,0.35,0.3)
del room
# =================== SECTION 2: EDM + METAL VOX 30-60 ===================
log('edm')
SAW={'Em':(64,67,71,76),'C':(64,67,72,76),'G':(62,67,71,74),'D':(62,66,69,74)}
SUB={'Em':28,'C':36,'G':31,'D':38}; FIFTH={'Em':35,'C':31,'G':38,'D':33}
def edm_chord(b): return prog[(b-15)%4]
ss_=Trk(30,63); sub=Trk(30,61); sub2=Trk(30,62); arp1=Trk(30,60); arp2=Trk(30,60); chug=Trk(30,60)
for b in range(15,30):
    t0=2*b; ch=edm_chord(b) if b<29 else 'Em'
    notes=SAW[ch]+((66,) if b==29 else ())+(SAW[ch][0]-12,)
    dur=2.0 if b<29 else 3.2
    Lb=T(dur)
    for m in notes:
        for v,det in enumerate([-0.19,-0.11,-0.04,0.0,0.05,0.12,0.2]):
            x=saw(m2f(m)*2**(det/12),Lb,rng.random())
            ss_.put(t0,fade(x,0.004,0.03 if b<29 else 1.2),0.14)
    # sub rolling 8ths, LFE2 fifth drone
    if b<29:
        for e8 in range(8):
            f=m2f(SUB[ch]); Ls_=T(0.25); t=np.arange(Ls_)/SR
            x=np.sin(2*np.pi*f*t)+0.15*np.sin(4*np.pi*f*t); sub.put(t0+e8*0.25,fade(x,0.003,0.03),1.0 if e8%2 else 0.85)
        f=m2f(FIFTH[ch]); t=np.arange(T(2.0))/SR; sub2.put(t0,fade(np.sin(2*np.pi*f*t),0.02,0.05),1.0)
        tones=list(SAW[ch])
        seq=[0,1,2,3,2,1,2,3]
        for s16 in range(16):
            m=tones[seq[s16%8]]+12; Lp=T(0.24); t=np.arange(Lp)/SR
            arp1.put(t0+s16*0.125,fade(saw(m2f(m),Lp)*np.exp(-t/0.09),0.001,0.02),1.0)
        for s8 in range(8):
            m=tones[[3,2,1,0][s8%4]]+24; Lp=T(0.45); t=np.arange(Lp)/SR
            arp2.put(t0+s8*0.25,fade((np.sin(2*np.pi*m2f(m)*t)+0.3*np.sin(2*np.pi*m2f(m)*3.0*t))*np.exp(-t/0.18),0.001,0.03),1.0)
        if b>=19:
            for bt in [0,0.25,0.75,1.0,1.5,2.0,2.25,2.75,3.0,3.5]:
                for k,m in enumerate((40,47)): chug.put(t0+bt*0.5+k*0.003,ks(m2f(m),0.12,0.12,0.45,seed=int(1e6*rng.random())),1.0)
tv=ss_.tv()
def cutf(t): return np.where(t<34,900*2**(5.5*np.clip((t-30)/4,0,1)),np.where(t<58,40000,40000*2**(-7.5*np.clip((t-58)/3.0,0,1))))
ssb=sweep_lp(ss_.b,tv,cutf); ssb=hp(ssb,150)
sc=sidechain(tv,0.72); ssb=nrm(ssb*sc)
e=np.clip((tv-58)/3.0,0,1)
for c,g in {L_:0.33,R_:0.33,LS:0.17,RS:0.17,LRS:0.08,RRS:0.08}.items(): add(c,ssb*(1-e),30,g)
for c,g in {LTF:0.1,RTF:0.1,LTR:0.08,RTR:0.08}.items(): add(c,ssb*(0.35+0.85*e),30,g)
cath.put(30,ssb,0.14)
subb=nrm(np.tanh(1.3*sub.b)*sidechain(sub.tv(),0.8,0.09)); place(subb,30,{C_:0.25,L_:0.1,R_:0.1}); _add(lfe1,subb,30,0.75)
s2=sub2.b*(1-sidechain(sub2.tv(),0.75,0.1)*0.0)*sidechain(sub2.tv(),0.6,0.15); _add(lfe2,s2,30,0.55)
a1=nrm(lp(arp1.b,3500,2)); tv=arp1.tv(); a1*=np.clip((tv-31)/3,0,1)
pan_ring(a1,30,360*(tv-30)/4.0,EAR,0.11); cath.put(30,a1,0.06)
a2=nrm(arp2.b); a2*=np.clip((tv-34)/2,0,1)
pan_ring(a2,30,-360*(tv-30)/6.0+45,HGT,0.07); cath.put(30,a2,0.05)
chb=gamp(chug.b,12,3800); place(chb,30,{L_:0.13,R_:0.13})
# EDM drums
KE=kick(170,42,0.6,0.03,0.32,0.4); CL=clap(); HE=metal(0.06,0.012,8000); HOE=metal(0.35,0.1,7000)
for b in range(15,29):
    t0=2*b
    for bt in range(4):
        place(KE,t0+bt*0.5,{C_:0.5,L_:0.16,R_:0.16}); _add(lfe1,KE,t0+bt*0.5,0.85); _add(lfe2,lp(KE,90,2),t0+bt*0.5,0.3)
        if bt in (1,3): place(CL,t0+bt*0.5,{C_:0.35,L_:0.2,R_:0.2}); place(S,t0+bt*0.5,{C_:0.25}); cath.put(t0+bt*0.5,CL,0.18)
        place(HOE,t0+bt*0.5+0.25,{L_:0.09,R_:0.09,LTF:0.05,RTF:0.05})
        for s in range(4):
            if s!=2: place(HE,t0+bt*0.5+s*0.125,{(R_ if s%2 else L_):0.07,(RTR if s%2 else LTR):0.03})
    if b in (15,19,23,27): place(CR,t0,{L_:0.25,R_:0.25,LTF:0.3,RTF:0.3,LTR:0.15,RTR:0.15})
# drop sub boom
Lb=T(2.5); t=np.arange(Lb)/SR; boom=np.sin(2*np.pi*np.cumsum(55*np.exp(-t/0.8)+30)/SR)*np.exp(-t/0.9)
_add(lfe1,boom,30,0.6); _add(lfe2,boom,30,0.6)
# downlifter rumble 58-62 -> LFE2
Lb=T(4.0); t=np.arange(Lb)/SR; dl=np.sin(2*np.pi*np.cumsum(80*np.exp(-t/1.5)+28)/SR)*np.exp(-t/1.6)*np.minimum(1,t/0.05)
_add(lfe2,dl,58,0.5)
del ss_,ssb,sc,arp1,arp2,a1,a2,chug,sub,sub2
# ---- vocals ----
log('vox')
def ld(i,n): 
    sr,x=wavfile.read(f'{OUT}/src_vox/v{i}_{n}.wav'); x=x.astype(np.float64); 
    if x.ndim>1: x=x[:,0]
    return x/(np.max(np.abs(x))+1e-9)
def comp(x,thr=0.25,ratio=4,rel_hz=12):
    env=np.sqrt(np.maximum(lp(x*x,rel_hz,1),1e-12)); g=np.where(env>thr,(env/thr)**(1/ratio-1),1.0); return x*g
LYR=["Out of the shadow, strike the spark!","Tear through the silence, break the dark!","Ignite the flame, let the embers rise!","We forge the light across the skies!","Hammer the night into burning gold!","Light in the darkness, fierce and bold!"]
vC=Trk(33,60); vLs=Trk(33,60); vRs=Trk(33,60)
for i in range(6):
    t0=34+4*i+0.03
    mn=ld(i,'main'); gr=ld(i,'growl'); db=ld(i,'dbl'); sc_=ld(i,'scream')
    n=max(len(mn),len(gr)); mn=np.pad(mn,(0,n-len(mn))); gr=np.pad(gr,(0,n-len(gr)))
    core=hp(mn,110)+0.45*hp(gr,70)
    core=comp(core/np.max(np.abs(core)))
    core=peq(core,2800,6,1.0); core=peq(core,300,-2,1.0)
    core=np.tanh(3.5*core/np.max(np.abs(core)))
    ring=core*(0.85+0.15*np.sin(2*np.pi*48*np.arange(len(core))/SR))
    core=lp(ring,9000,2); vC.put(t0,nrm(core),1.0)
    for trk,src,dl_,st in [(vLs,db,0.018,4.5),(vRs,sc_,0.027,6.0)]:
        x=comp(hp(src,180)); x=np.tanh(st*x/np.max(np.abs(x))); x=lp(peq(x,3200,5,1),8500,2); trk.put(t0+dl_,nrm(x),1.0)
place(vC.b,33,{C_:0.55,L_:0.1,R_:0.1}); add(LS,vLs.b,33,0.2); add(RS,vRs.b,33,0.2); add(L_,vLs.b,33,0.07); add(R_,vRs.b,33,0.07)
cath.put(33,vC.b,0.35); cath.put(33,vLs.b+vRs.b,0.12)
log('cathedral')
reverb(cath,4.2,5.5,0.04,6000,CATH,300,0.42,0.25)
del cath,vC,vLs,vRs
# =================== SECTION 3: BLUES & JAZZ 60-90 ===================
log('jazz')
JZ=[('Em9',(55,59,62,66)),('Em9',(55,59,62,66)),('A13',(55,59,61,66)),('A13',(55,59,61,66)),('Dm9',(53,57,60,64)),('Dm9',(53,57,60,64)),
    ('G13',(53,57,59,64)),('G13',(53,57,59,64)),('Cmaj9',(52,55,59,62)),('Cmaj9',(52,55,59,62)),('F#m7b5',(54,57,60,64)),('B7b9',(51,57,60,63)),
    ('Emaj9',(56,59,63,66)),('Emaj9',(56,59,63,66)),('Emaj9',(56,59,63,66))]
WALK=[(40,43,45,47),(50,47,43,44),(33,37,40,43),(42,40,37,39),(38,41,45,48),(45,41,38,42),(31,35,38,41),(40,38,35,37),
      (36,40,43,47),(45,43,40,41),(42,45,48,45),(35,39,42,41),(40,44,47,49)]
SW=2/3
rh=Trk(57,90); ub=Trk(57,90); sax_t=Trk(60,90); gtr=Trk(60,90)
for b,(nm,v) in enumerate(JZ):
    t0=60+2*b
    if b<12:
        for bt,du,vel in [(0,1.4,0.75),(1+SW,0.8,0.6)] if b%2==0 else [(0+SW,0.9,0.55),(2,1.6,0.7)]:
            for k,m in enumerate(v): rh.put(t0+bt*0.5+k*0.006,rhodes(m2f(m),du*0.5,vel),1.0)
    elif b==12:
        for k,m in enumerate(v+(76,)): rh.put(t0+k*0.05,rhodes(m2f(m),3.6,0.7),1.0)
    elif b==13:
        for k,m in enumerate((52,)+v+(78,)): rh.put(86.0+k*0.07,rhodes(m2f(m),3.2,0.62),1.0)
for b,ns in enumerate(WALK):
    t0=60+2*b
    for q,m in enumerate(ns):
        x=ks(m2f(m),0.62,1.6,0.35,0.24,0.2,seed=500+b*4+q); t=np.arange(len(x))/SR
        x=x+0.6*np.sin(2*np.pi*m2f(m)*t)*np.exp(-t/0.3); ub.put(t0+q*0.5,fade(x,0.004,0.06),0.95 if q%2==0 else 0.85)
for tt_,m in [(59.0,35),(59.5,39)]:
    x=ks(m2f(m),0.6,1.6,0.35,0.24,0.2,seed=int(tt_*10)); t=np.arange(len(x))/SR; x=x+0.6*np.sin(2*np.pi*m2f(m)*t)*np.exp(-t/0.3); ub.put(tt_,fade(x,0.004,0.06),0.8)
x=ks(m2f(28),4.0,3.0,0.35,0.22,0.2,seed=777); t=np.arange(len(x))/SR; x=x+0.7*np.sin(2*np.pi*m2f(28)*t)*np.exp(-t/1.2); ub.put(86.0,fade(x,0.004,1.0),1.0)
x=ks(m2f(40),2.0,2.0,0.35,0.22,0.2,seed=778); ub.put(84.0,x,0.9)
ubb=lp(np.tanh(1.2*ub.b),1800,2); ubb=nrm(ubb)
place(ubb,57,{C_:0.42,L_:0.14,R_:0.14}); _add(lfe1,ubb,57,0.55); _add(lfe2,ubb,57.012,0.35); club.put(57,ubb,0.1)
rtv=rh.tv(); rhb=nrm(rh.b); trem=np.sin(2*np.pi*2.6*rtv)
place(rhb*(0.6+0.4*trem),57,{L_:0.25,LS:0.08}); place(rhb*(0.6-0.4*trem),57,{R_:0.25,RS:0.08}); add(C_,rhb,57,0.05); club.put(57,rhb,0.25)
def SB(b,bt): return 60+2*b+bt*0.5
def sax(notes,trk):
    Ls_=len(trk.b); f=np.zeros(Ls_); a=np.zeros(Ls_)
    for st,du,m,vel in notes:
        i0=T(st-trk.t0); i1=min(Ls_,T(st-trk.t0+du)); n=i1-i0
        env=np.ones(n)*vel; at=min(T(0.035),n); env[:at]*=np.linspace(0.2,1,at); rl=min(T(0.06),n); env[-rl:]*=np.linspace(1,0.15,rl)
        f[i0:i1]=m2f(m); a[i0:i1]=np.maximum(a[i0:i1],env)
    idx=np.where(f>0,np.arange(Ls_),0); idx=np.maximum.accumulate(idx); f=f[idx]; f[f==0]=f[f>0][0]
    f=lp(f,30,1); a=lp(a,40,1)
    tv=trk.tv(); vib=1+0.005*np.sin(2*np.pi*5.3*tv)*np.clip(a,0,1)
    ph=2*np.pi*np.cumsum(f*vib)/SR; y=np.zeros(Ls_)
    act=a>1e-4
    for k in range(1,19):
        w=(1/k**0.9)*(np.clip(a,0,1)**(0.08*k))
        y+=np.where(act,w*np.sin(k*ph),0)
    y*=a; y=peq(y,550,8,1.2); y=peq(y,1500,6,1.5); y=peq(y,3000,3,2); y=lp(y,7000,2)
    br=bp(rng.standard_normal(Ls_),1500,5000)*a*0.06
    trk.b+=nrm(y+br)
S1=[(2,SW,71),(2+SW,1-SW,74),(3,1,76),(4,SW,74),(4+SW,1-SW,71),(5,1,69),(6,SW,67),(6+SW,1-SW,69),(7,2,71),(9,SW,73),(9+SW,1-SW,76),(10,1,78),(11,1,76),(12,SW,73),(12+SW,1-SW,71),(13,2.5,69)]
S2=[(24+SW,1-SW,71),(25,SW,74),(25+SW,1-SW,76),(26,1,79),(27,1,77),(28,SW,76),(28+SW,1-SW,74),(29,1,71),(30,2,74)]
S3=[(40,1,72),(41,1,69),(42,SW,66),(42+SW,1-SW,64),(43,1,63),(44,1,71),(45,1,72),(46,1,69),(47,1,63),(48,4,68),(52,10,68)]
def mk(seq,vel=0.9): return [(60+bt*0.5,du*0.5*1.02,m,vel) for bt,du,m in seq]
sxC=Trk(60,90); sax(mk(S1),sxC); sxR=Trk(60,90); sax(mk(S2),sxR); sxF=Trk(60,90); sax(mk(S3,0.85),sxF)
tvx=sxF.tv(); sxF.b*=np.where(tvx>86,np.clip(1-(tvx-86)/3.5,0,1)**1.5,1)
place(sxC.b,60,{C_:0.3,L_:0.06,R_:0.06}); place(sxR.b,60,{R_:0.26,C_:0.1,RS:0.04}); place(sxF.b,60,{C_:0.27,L_:0.05,R_:0.05})
club.put(60,sxC.b+sxR.b+sxF.b,0.25)
G1=[(16+SW,1-SW,69),(17,SW,72),(17+SW,1-SW,74),(18,1,77),(19,0.5,76),(19.5,0.5,74),(20,1.5,72),(21+SW,1-SW,69),(22,2,74)]
G2=[(32,1,76),(33,SW,79),(33+SW,1-SW,76),(34,1,74),(35,1,71),(36,SW,72),(36+SW,1-SW,71),(37,2,67)]
G3=[(48,0.5,64),(48.5,0.5,68),(49,0.5,71),(49.5,0.5,75),(50,6,78)]
for bt,du,m in G1+G2+G3:
    if du>0.6: gtr.put(60+bt*0.5-0.03,ks(m2f(m-1),0.03,0.5,0.7,seed=int(bt*100)),0.5)
    gtr.put(60+bt*0.5,ks(m2f(m),du*0.5+0.25,2.2,0.65,seed=int(bt*100)+m),0.9)
gb=gamp(gtr.b,3.0,3800,0.05); place(gb,60,{L_:0.26,C_:0.07,LS:0.04}); club.put(60,gb,0.22)
# jazz drums
for b in range(0,12):
    t0=60+2*b
    for bt,acc in [(0,0.7),(1,1.0),(1+SW,0.55),(2,0.75),(3,1.0),(3+SW,0.55)]:
        place(ride(acc),t0+bt*0.5,{R_:0.11,RTF:0.06,C_:0.03}); club.put(t0+bt*0.5,ride(acc),0.04)
    for bt in (1,3):
        place(metal(0.05,0.012,3000,0.2),t0+bt*0.5,{L_:0.07}); place(lp(S,4500,2)*0.35,t0+bt*0.5,{C_:0.12,L_:0.05,R_:0.05})
    for bt in range(4):
        place(kick(110,50,0.4,0.03,0.2,0.05),t0+bt*0.5,{C_:0.12}); _add(lfe1,kick(110,50,0.4,0.03,0.2,0.05),t0+bt*0.5,0.12)
bs=Trk(60,85); tvb=bs.tv(); ph=np.mod((tvb-60)/0.5,1.0)
sw_=bp(rng.standard_normal(len(tvb)),1500,8000)*(0.35+0.65*np.sin(np.pi*ph)**2)*np.clip((85-tvb)/1.5,0,1)
place(sw_,60,{C_:0.025,L_:0.02,R_:0.02}); club.put(60,sw_,0.03)
# brushed cymbal swells (58-60 and 83-86)
for a0,a1_,pk in [(57.0,60.05,0.32),(82.8,86.05,0.2)]:
    Lc=T(a1_-a0); tc=np.arange(Lc)/SR; x=nrm(metal(a1_-a0,30.0,3500,1.5))*(tc/tc[-1])**2.5; x=fade(x,0.01,0.01)
    place(x,a0,{R_:0.25*pk/0.32,LTF:0.35*pk/0.32,RTF:0.35*pk/0.32,LTR:0.2*pk/0.32,RTR:0.2*pk/0.32}); club.put(a0,x,0.15)
place(ride(0.9),86.0,{R_:0.1,RTF:0.08}); place(CR*0.4,60.0,{RTF:0.15,R_:0.12})
log('club')
reverb(club,1.15,2.0,0.015,7500,CLUB,700,0.55,0.25)
del club
# =================== LFE + MASTER ===================
log('lfe/master')
for c,src,g in [(LF1,lfe1,0.42),(LF2,lfe2,0.6)]:
    y=lp(lp(src.astype(np.float64),120,4),120,4)*g; bus[c]=y.astype(np.float32)
del lfe1,lfe2
for c in range(NCH):
    if c in (LF1,LF2): continue
    bus[c]=hp(bus[c].astype(np.float64),22,2).astype(np.float32)
tv=np.arange(N)/SR; jg=(10**(3.5/20)-1)*np.clip((tv-58.5)/3.0,0,1)**1+1; bus*=jg.astype(np.float32)[None,:]; del tv,jg
# end fade 87.0->89.85, silence after
tv=np.arange(T(3.0))/SR+87.0; fe=np.where(tv<89.85,0.5*(1+np.cos(np.pi*np.clip((tv-87.0)/2.85,0,1))),0).astype(np.float32)
bus[:,T(87.0):]*=fe[:N-T(87.0)]
bus[:,:T(0.005)]*=np.linspace(0,1,T(0.005),dtype=np.float32)
sub_=np.abs(bus[:,::7]); q=float(np.percentile(sub_,99.995)); pk0=float(sub_.max()); del sub_
log('pre-master peak',pk0,'p99.995',q)
g=0.78/q; TH=0.78
for c in range(NCH):
    x=bus[c]*g; a=np.abs(x); m=a>TH
    x[m]=np.sign(x[m])*(TH+(1-TH)*np.tanh((a[m]-TH)/(1-TH))); bus[c]=x
pk=float(np.max(np.abs(bus))); target=10**(-1/20); bus*=np.float32(target/pk)
log('peak',float(np.max(np.abs(bus))))
# write WAV float32 EXTENSIBLE
def write_wav(path,data):
    nch,n=data.shape; ba=4*nch; ds=n*ba
    fmt=struct.pack('<HHIIHH',0xFFFE,nch,SR,SR*ba,ba,32)+struct.pack('<HHI',22,32,0)+bytes.fromhex('0300000000001000800000aa00389b71')
    fact=struct.pack('<4sII',b'fact',4,n)
    with open(path,'wb') as f:
        f.write(struct.pack('<4sI4s',b'RIFF',4+(8+len(fmt))+len(fact)+8+ds,b'WAVE')); f.write(struct.pack('<4sI',b'fmt ',len(fmt))+fmt); f.write(fact)
        f.write(struct.pack('<4sI',b'data',ds)); step=SR*2
        for i in range(0,n,step): f.write(np.ascontiguousarray(data[:,i:i+step].T).astype('<f4').tobytes())
write_wav(f'{OUT}/light_in_darkness_724.wav',bus); log('wav written')
# stereo binaural-ish preview
AZ=[30,-30,0,0,0,90,-90,150,-150,45,-45,135,-135]; EL=[0,0,0,0,0,0,0,0,0,45,45,45,45]
st=np.zeros((2,N))
for c in range(NCH):
    x=bus[c].astype(np.float64)
    if c in (LF1,LF2): st+=0.5*x; continue
    p=np.sin(np.radians(AZ[c]))*np.cos(np.radians(EL[c]))
    if abs(AZ[c])>90: x=lp(x,11000,2)*0.9
    if EL[c]>0: x=peq(x,7500,3,1.0)*0.85
    gl=np.sqrt((1+0.85*p)/2); gr=np.sqrt((1-0.85*p)/2); itd=T(0.00066*abs(p))
    far=lp(x,4500,1)*abs(p)+x*(1-abs(p)); far=np.concatenate([np.zeros(itd),far[:N-itd]])
    if p>=0: st[0]+=gl*x; st[1]+=gr*far
    else: st[1]+=gr*x; st[0]+=gl*far
st=ss.resample_poly(st,1,4,axis=1); st*=10**(-1/20)/np.max(np.abs(st))
wavfile.write(f'{OUT}/preview_tmp.wav',48000,st.T.astype(np.float32))
log('done')
