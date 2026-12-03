import sys, time, itsq, rx
path=sys.argv[1]; lim=int(sys.argv[2]) if len(sys.argv)>2 else 10**9
n=ok=0; t=time.time()
for rec in itsq.records(path):
    if n>=lim: break
    n+=1
    r=rx.receive_sci(rec)
    if r is None: print(rec["seq"],"no candidate"); continue
    ok+=r["ok"]
    extra=""
    if r["ok"]:
        f=rx.parse_sci1(r["sci"],10); extra=f"SCI={''.join(map(str,r['sci']))} nX={r['n_id_x']} mcs?={f['mcs']}"
    print(f"t0={r["t0"]-r["sf"].t0_cp:+5d} seq={rec["seq"]:4d} fs={rec['fs']/1e6:5.2f} foff={rec['foff_hz']/1e3:7.1f}k cp={r['cp']:.2f} cfo={r['cfo']:7.0f} score={r['score']:.2f} prb={r['prb']} ncs={r['ncs']} d={r['delta']} conj={int(r['conj'])} ok={int(r['ok'])} {extra}")
print(f"{ok}/{n} CRC ok, {time.time()-t:.1f}s")
