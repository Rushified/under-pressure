import sys,struct,hashlib
def data(p):
    b=open(p,'rb').read(); i=12
    while i<len(b):
        cid=b[i:i+4]; sz=struct.unpack('<I',b[i+4:i+8])[0]
        if cid==b'data': return b[i+8:i+8+sz]
        i+=8+sz+(sz&1)
a,b=data(sys.argv[1]),data(sys.argv[2])
print("  %s  bytes ref=%d ff=%d  identical=%s"%(sys.argv[3],len(a),len(b),a==b))
