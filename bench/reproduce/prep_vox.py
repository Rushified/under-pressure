
import subprocess, os
import os
D=os.path.join(os.path.dirname(os.path.abspath(__file__)),'src_vox')
for i in range(6):
    for name,src,pitch in [('main','rms',0.84),('growl','rms',0.5),('dbl','awb',0.89),('scream','awb',1.06)]:
        subprocess.run(['ffmpeg','-y','-hide_banner','-loglevel','error','-i',f'{D}/l{i}_{src}.wav','-af',f'rubberband=pitch={pitch}:formant=preserved,aresample=192000:resampler=soxr','-c:a','pcm_f32le',f'{D}/v{i}_{name}.wav'],check=True)
print('ok')
