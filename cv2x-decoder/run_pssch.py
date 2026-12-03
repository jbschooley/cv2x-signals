import sys, time, itsq, rx, numpy as np
path=sys.argv[1]; lim=int(sys.argv[2]) if len(sys.argv)>2 else 10**9; dump=sys.argv[3] if len(sys.argv)>3 else None
n=nsci=ntb=0; t=time.time(); out=open(dump,"w") if dump else None
for rec in itsq.records(path):
    if n>=lim: break
    n+=1
    r=rx.receive_sci(rec)
    if not (r and r["ok"]): continue
    nsci+=1; r["sf"].set_t0(r["t0"])
    try:
        p=rx.decode_pssch(r["sf"], r)
    except Exception as ex:  # keep going: one odd capture must not stop a long run
        p=dict(ok=False, why=f"error {type(ex).__name__}: {ex}")
    ntb+=p["ok"]
    print(f"seq={rec['seq']:4d} prb={r['prb']} SCI={''.join(map(str,r['sci']))} -> PSSCH prb {p.get('p0')}+{p.get('nprb')} qm={p.get('qm')} tbs={p.get('tbs')} dmrs={p.get('dmrs_score',0):.2f} nssf={p.get('nssf')} rel={p.get('rel')} ok={int(p['ok'])} {p.get('why','')}", flush=True)
    if p["ok"] and out:
        b=np.packbits(p["bits"]).tobytes().hex(); out.write(f"{rec['seq']},{rec['uptime_us']},{r['n_id_x']},{p['tbs']},{b}\n")
print(f"{nsci}/{n} SCI ok, {ntb}/{nsci} TB CRC ok, {time.time()-t:.0f}s")
