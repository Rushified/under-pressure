import random,subprocess,sys
random.seed(7)
F='/tmp/ffdev/ffmpeg-7.1/ffmpeg'
res={'ok':0,'err':0,'crash':0}
for src in ['spatial_orbit_demo.upa','wtc_studio_11ch_24_96.upa']:
    b=bytearray(open(src,'rb').read())
    for i in range(60):
        m=bytearray(b)
        kind=i%3
        if kind==0:
            for _ in range(random.randint(1,6)): m[random.randrange(0,600)]^=1<<random.randrange(8)   # header
        elif kind==1:
            m=m[:random.randrange(12,len(m))]                                                         # truncate
        else:
            for _ in range(random.randint(1,20)): m[random.randrange(0,len(m))]=random.randrange(256) # anywhere
        open('fz.upa','wb').write(m)
        for mode in ('packet','pcm'):
            p=subprocess.run([F,'-v','quiet','-upa_output',mode,'-i','fz.upa','-c','copy','-f','null','-'],capture_output=True,timeout=60)
            if p.returncode<0: res['crash']+=1; open('crash_%s_%d.upa'%(mode,i),'wb').write(m)
            elif p.returncode==0: res['ok']+=1
            else: res['err']+=1
print(res)
