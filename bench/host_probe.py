"""Optional Windows counters for isolated Horizon benchmark processes, using the runner's clock.

Usage under the pinned tools import path
    python host_probe.py path/to/lod_view_bench.py [driver args]
The observer stops with the measurement. It reads only our child handle and system totals.
"""
import os,sys,time,json,threading,csv,ctypes as c,importlib.util
from pathlib import Path

class Memory(c.Structure):
    _fields_=[('size',c.c_uint32),('faults',c.c_uint32)]+[(k,c.c_size_t)for k in
        ('peak_rss','rss','peak_pool','pool','peak_nonpaged','nonpaged','page','peak_page','private')]
class IO(c.Structure):
    _fields_=[(k,c.c_uint64) for k in ('reads','writes','other','read_bytes','written_bytes','other_bytes')]
class MemStatus(c.Structure):
    _fields_=[('size',c.c_uint32),('load',c.c_uint32)]+[(k,c.c_uint64)for k in
        ('total','free','total_commit','unused_commit','total_virtual','available_virtual','extra_virtual')]
class Value(c.Structure):
    _fields_=[('code',c.c_uint32),('value',c.c_double)]
def api(dll,name,*args):
    f=getattr(dll,name)
    f.argtypes=args
    f.restype=c.c_int
    return f

class Counters:
    def __init__(self,proc,drive):
        self.proc=proc
        self.handle=c.c_void_p(int(proc._handle))
        h,p,dword=c.c_void_p,c.POINTER,c.c_uint32
        k,pdh=c.WinDLL('kernel32'),c.WinDLL('pdh')
        self.memory=api(k,'K32GetProcessMemoryInfo',h,p(Memory),dword)
        self.io=api(k,'GetProcessIoCounters',h,p(IO))
        self.system=api(k,'GlobalMemoryStatusEx',p(MemStatus))
        self.times=api(k,'GetProcessTimes',h,p(c.c_uint64),p(c.c_uint64),p(c.c_uint64),p(c.c_uint64))
        self.handles=api(k,'GetProcessHandleCount',h,p(dword))
        begin=api(pdh,'PdhOpenQueryW',c.c_wchar_p,c.c_size_t,p(h))
        self.query=h()
        if begin(None,0,c.byref(self.query))!=0:raise ValueError('PDH unavailable')
        self.collect=api(pdh,'PdhCollectQueryData',h)
        self.end=api(pdh,'PdhCloseQuery',h)
        add=api(pdh,'PdhAddEnglishCounterW',h,c.c_wchar_p,c.c_size_t,p(h))
        self.get=api(pdh,'PdhGetFormattedCounterValue',h,dword,p(dword),p(Value))
        self.counters={}
        names={'cpu_total':r'\Processor(_Total)\% Processor Time',
            'pages_in':r'\Memory\Pages Input/sec','pages_out':r'\Memory\Pages Output/sec',
            'page_reads':r'\Memory\Page Reads/sec'}
        for disk in sorted({drive.upper(),os.environ.get('SystemDrive','C:').upper()}):
            for label,name in [('q','Current Disk Queue Length'),('r_s','Avg. Disk sec/Read'),
                               ('w_s','Avg. Disk sec/Write'),('in_s','Disk Read Bytes/sec'),
                               ('out_s','Disk Write Bytes/sec')]:
                names[disk[0]+'_'+label]=fr'\LogicalDisk({disk})\{name}'
        for k,name in names.items():
            counter=h()
            if add(self.query,name,0,c.byref(counter))!=0:
                self.close()
                raise ValueError(name)
            self.counters[k]=counter
        self.collect(self.query)
    def close(self):
        if self.query:
            self.end(self.query)
            self.query=None
    def sample(self,origin):
        start=time.perf_counter()
        p=Memory()
        p.size=c.sizeof(p)
        m=MemStatus()
        m.size=c.sizeof(m)
        io=IO()
        times=[c.c_uint64() for _ in range(4)]
        handles=c.c_uint32()
        if not (self.memory(self.handle,c.byref(p),c.sizeof(p)) and self.system(c.byref(m))
                and self.io(self.handle,c.byref(io)) and self.times(self.handle,*map(c.byref,times))
                and self.handles(self.handle,c.byref(handles))):
            raise RuntimeError('process counter read failed')
        row=dict(t=round(start-origin,6),rss=p.rss,commit=p.private,available=m.free,commit_left=m.unused_commit,
                 handles=handles.value,soft_and_hard_faults=p.faults,process_in=io.read_bytes,process_out=io.written_bytes,
                 user_cpu=times[3].value/1e7,system_cpu=times[2].value/1e7)
        good=not self.collect(self.query)
        for k,counter in self.counters.items():
            v=Value()
            valid=good and not self.get(counter,0x200,None,c.byref(v))and v.code in [0,1]
            row[k]=round(v.value,7)if valid else None
        row['cost_ms']=round((time.perf_counter()-start)*1000,4)
        return row

def sample_process(proc,origin,drive,stop,rows,errors,interval=.25):
    probe=None
    try:
        probe=Counters(proc,drive)
        while not stop.is_set() and proc.poll() is None:
            rows.append(probe.sample(origin))
            if len(rows)>=150000:raise RuntimeError('diagnostic duration exceeded')
            stop.wait(interval)
    except Exception as e:
        errors.append(repr(e))
    finally:
        if probe:probe.close()

def watch(func):
    def wrapped(proc,ctl,args,out,start,summary,events):
        rows=[]
        errors=[]
        stop=threading.Event()
        thread=threading.Thread(target=sample_process,args=(proc,start,out.drive,stop,rows,errors),daemon=True)
        thread.start()
        try:
            return func(proc,ctl,args,out,start,summary,events)
        finally:
            stop.set()
            thread.join(15)
            if thread.is_alive():errors.append('counters did not finish')
            elif rows:
                with (out/'host.csv').open('w',newline='')as f:
                    w=csv.DictWriter(f,fieldnames=rows[0].keys())
                    w.writeheader()
                    w.writerows(rows)
            summary['host']=dict(samples=len(rows),errors=errors,interval=.25)
    return wrapped
def run():
    if sys.argv[1]=='--test':
        import subprocess
        with subprocess.Popen([sys.executable,'-c','input(); print(sum(i**2 for i in range(4000000)),flush=True); input()'],
                              stdin=subprocess.PIPE,stdout=subprocess.PIPE) as proc:
            cts=Counters(proc,Path(__file__).resolve().drive)
            try:
                start=time.perf_counter()
                a=cts.sample(start)
                proc.stdin.write(b'1\n')
                proc.stdin.flush()
                assert int(proc.stdout.readline())>0
                b=cts.sample(start)
                print(b)
                for k in ['D_q','cpu_total','pages_in','C_q','D_r_s','D_w_s']:
                    assert b[k] is not None and b[k]>=0,(k,b[k])
                assert b['user_cpu']>a['user_cpu'] and b['rss'] and b['commit'] and b['handles']
            finally:
                cts.close()
                proc.communicate(b'0\n',timeout=30)
        return
    path=Path(sys.argv.pop(1))
    if 'APPA_HORIZON' in os.environ:sys.path.insert(0,str(Path(os.environ['APPA_HORIZON'])/'tools'))
    else:sys.path.insert(0,str(Path.cwd()/'tools'))
    spec=importlib.util.spec_from_file_location('lod_driver',path)
    driver=importlib.util.module_from_spec(spec)
    spec.loader.exec_module(driver)
    driver.measure=watch(driver.measure)
    driver.main()
if __name__=='__main__':run()
