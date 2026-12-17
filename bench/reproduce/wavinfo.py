import struct,os
def wavinfo(f):
    with open(f,'rb') as h:
        h.read(12); ch=sr=bits=0
        while True:
            hd=h.read(8)
            if len(hd)<8: raise Exception('no data')
            cid,sz=hd[:4],struct.unpack('<I',hd[4:])[0]
            if cid==b'fmt ': 
                b=h.read(sz); ch,sr=struct.unpack('<HI',b[2:8]); bits=struct.unpack('<H',b[14:16])[0]
            elif cid==b'data':
                n=sz
                if n==0xFFFFFFFF or h.tell()+n>os.path.getsize(f): n=os.path.getsize(f)-h.tell()
                return ch,sr,bits,h.tell(),n
            else: h.seek(sz+(sz&1),1)
