import os,time,tempfile,resource,concurrent.futures as c,multiprocessing as m
def one(n):
    d=tempfile.mkdtemp(); fs=[f"{d}/{i}" for i in range(50)]
    for f in fs: open(f,'w').write('x'*300)
    r={}
    def t(k,g,reps):
        a=resource.getrusage(resource.RUSAGE_SELF); w=time.time()
        for i in range(reps): g(i)
        b=resource.getrusage(resource.RUSAGE_SELF); r[k]=((time.time()-w)/reps*1e6,(b.ru_stime-a.ru_stime)/reps*1e6)
    def op(i): os.close(os.open(fs[i%50],os.O_RDONLY))
    t('stat',lambda i:os.stat(fs[i%50]),4000); t('open+close',op,4000)
    for f in fs: os.unlink(f)
    os.rmdir(d); return r
if __name__=='__main__':
    for p in (1,4,8):
        with m.Pool(p) as pool: rs=pool.map(one,range(p))
        for k in rs[0]: print(p,'processes',k,'wall us %.1f  system us %.1f'%tuple(sum(x[k][j] for x in rs)/p for j in (0,1)))
