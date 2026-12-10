import os
import signal
import subprocess
import sys
import time
from datetime import datetime, timezone
from itertools import count
from pathlib import Path

recorder, run_dir, rate, *extra = sys.argv[1:]
env_gain = os.environ.get("MT7921_GAIN")
if env_gain and "--gain" not in extra:
    extra = [*extra, "--gain", env_gain]
run = Path(run_dir)
run.mkdir(exist_ok=True)
child = None
stopping = False

def stop(*_):
    global stopping
    stopping = True
    if child is not None and child.poll() is None:
        child.terminate()

signal.signal(signal.SIGINT, stop)
signal.signal(signal.SIGTERM, stop)
(run / "birria.pid").write_text(f"{os.getpid()}\n")

empty = 0
for seq in count(1):
    if stopping:
        break
    stem = f"mt7921-{seq:03d}"
    output = run / f"{stem}.cs16"
    with (run / f"{stem}.log").open("x") as log:
        extra_str = (" extra=" + " ".join(extra)) if extra else ""
        log.write(f"start_utc={datetime.now(timezone.utc).isoformat()} sample_rate={rate} frequency=5915000000{extra_str}\n")
        log.flush()
        child = subprocess.Popen([recorder, "--frequency", "5915000000", "--rate", rate, *extra, str(output)],
                                 stdout=log, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL)
        if stopping:
            stop()
        status = child.wait()
        log.write(f"end_utc={datetime.now(timezone.utc).isoformat()} exit_status={status}\n")
    if stopping or status == 0:
        break
    empty = 0 if output.is_file() and output.stat().st_size else empty + 1
    if empty == 3:
        sys.exit("BirriaSDR failed to start three times. See the segment logs.")
    time.sleep(1)
