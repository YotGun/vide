"""Original 120 bpm stereo score for the two cuts. Run with numpy and scipy."""
import numpy as np
from scipy.signal import butter, sosfilt
from scipy.io.wavfile import write
from pathlib import Path
R = 48000
rng = np.random.default_rng(418)
tau = np.pi*2
def time(d): return np.arange(round(d*R))/R
def put(at,w,pan=0):
    i=round(R*at)
    n=min(len(mix)-i,len(w))
    if n>0:mix[i:i+n] += w[:n,None]*np.sqrt([1-pan,1+pan])
def note(at,key,d,vol,pan=0,pad=False):
    t=time(d)
    p=t*tau*440*2**((key-69)/12)
    if pad:
        w=(np.sin(p*.998)+np.sin(p*1.002)+.33*np.sin(2*p)+.14*np.sin(3*p))*.47
        w*=np.minimum(1,t/.34)*np.minimum(1,(d-t)/.68)
    else:
        w=np.sin(p+1.8*np.exp(-16*t)*np.sin(p*2.003))+.21*np.sin(p*2.001)+.10*np.sin(p*3.99)
        w*=np.exp(-4.8*t/d)*np.minimum(1,320*t)*np.minimum(1,80*(d-t))
    put(at,w*vol,pan)
def noise(t,lo,hi):
    s=sosfilt(butter(2,[lo,hi],fs=R,output="sos",btype="bandpass"),rng.normal(size=len(t)))
    return s/s.std()
def hit(at,vol=.43):
    t=time(.45)
    put(at,vol*(np.sin(tau*(48*t+2.75*(1-np.exp(-42*t))))*np.exp(-10*t)+.14*noise(t,600,5000)*np.exp(-250*t))*np.minimum(1,800*t))
def tick(at,v=.13,k=1400):
    t=time(.105)
    put(at,v*(.48*noise(t,650,6800)*np.exp(-103*t)+np.sin(tau*k*t)*np.exp(-93*t)+.6*np.sin(tau*.48*k*t)*np.exp(-70*t)),rng.uniform(-.3,.3))
def lift(end,d=.53,v=.061):
    t=time(d)
    for side in [-.76,.76]:
        put(end-d,noise(t,290,3400)*v*np.sin(np.pi*t/d)**2*(t/d)**2.2,side)
def bass(at,key,d=.39):
    t=time(d); p=tau*440*2**((key-69)/12)*t
    w=np.tanh(1.28*np.sin(p)+.28*np.sin(2*p)+.12*np.sin(3*p))
    put(at,.207*w*np.minimum(1,25*t)*np.minimum(1,15*(d-t))*np.exp(-1.5*t))
def make(short):
    global mix
    length=15 if short else 35
    mix=np.zeros((R*length,2))
    chords=[(38,[57,61,64,66]),(33,[56,59,61,64]),(37,[56,59,64,68]),(30,[54,57,61,64])]
    for bar in range(7 if short else 16):
        at=bar*2
        root,keys=chords[bar%4]
        for j,k in enumerate(keys): note(at+j*.023,k,2.85,.041,(-.65,.39,-.27,.65)[j],True)
        sparse=bar in ([0,3,6] if short else [0,5,6,11,13,15])
        if sparse: continue
        for n in [0,.75,1.5]:
            bass(at+n,root,.55 if n==0 else .33)
            hit(at+n,.38 if not n else .28)
        for n in [.5,1.5]:
            t=time(.22)
            put(at+n,.072*noise(t,1000,9000)*np.exp(-24*t)+.081*np.sin(184*tau*t)*np.exp(-30*t))
        for i in range(8):
            t=time(.11)
            put(at+i*.25+.007*(i%2),(.019+.017*(i%2))*noise(t,7200,15400)*np.exp(-t*(42 if i%2 else 79)),.36*(-1)**i)
        for i,n in enumerate([.0,.375,.75,1.25,1.625]):
            note(at+n,keys[[1,3,2,0,2][i]]+12,.61,.058 if i else .076,(-1)**i*.38)
    # Shared two-note identity, followed by a brighter answer at the close.
    for at,k in [(.04,69),(.54,76),(.83,78),(1.18,73)]:
        note(at,k,1.54,.122);note(at+.25,k,1,.026,.63)
    hits=[2,3.5,4.5,5.5,7.5,8.5,9.5,11,13] if short else [2.8,6,8.5,10.9,14.4,19.3,20.9,23,27,27.5,28,31]
    for i,at in enumerate(hits):
        if i in (0,3,6,7,8,11):lift(at+.056,.67,.093)
        tick(at,.136,1050+90*(i%3))
        if not i or i>=6: hit(at,.35)
    for i in range(5):
        at=(5.78 if short else 12)+i*.4
        tick(at,.159,1270+i*82)
    for at,k in ([(7.5,73),(8.5,76),(9.5,78)] if short else [(14.4,73),(19.3,76),(21,78),(27,69),(27.5,73),(28,76)]):
        note(at,k,1.25,.105)
    for side in [-.74,.74]:
        t=time(2 if short else 4)
        put(11 if short else 23,noise(t,160,3700)*.018*np.sin(np.pi*t/t[-1])**1.2,side)
    end=13 if short else 31
    for i,k in enumerate([38,57,61,64,69,76,78]):
        note(end+.064*i,k,2.9,.102 if i==0 else .069,(i-3)*.16)
    # Very short early reflections and a wide diffuse tail, kept below the clicks.
    early=mix.copy()
    for delay,amt in [(.051,.086),(.107,.066),(.1875,.104),(.375,.069),(.563,.045),(.75,.034)]:
        s=int(delay*R);mix[s:]+=early[:-s,::-1]*amt
    mix=sosfilt(butter(2,29,btype="highpass",fs=R,output="sos"),mix,axis=0)
    mix=np.tanh(1.72*mix)
    mix[-R:]*=np.linspace(1,0,R)[:,None]**1.6
    mix*=.85/np.max(np.abs(mix))
    write(Path('film/assets')/('short.wav' if short else 'score.wav'),R,np.int16(mix*32767))
make(False)
make(True)
