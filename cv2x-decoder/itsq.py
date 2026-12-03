"""Load ITSQ capture records (raw.bin from capture.py or the phone app) as numpy arrays."""
import struct
import numpy as np

HDR = 44


def records(path):
    buf = open(path, "rb").read()
    i = buf.find(b"ITSQ")
    while i >= 0 and i + HDR <= len(buf):
        n, = struct.unpack_from("<H", buf, i + 32)
        if i + HDR + n > len(buf):
            break
        h = buf[i:i + HDR]
        yield dict(
            seq=struct.unpack_from("<I", h, 8)[0], uptime_us=struct.unpack_from("<I", h, 12)[0],
            mhz=struct.unpack_from("<H", h, 20)[0], decim=h[22], gainbyte=h[23],
            fs=struct.unpack_from("<I", h, 24)[0], foff_hz=struct.unpack_from("<i", h, 28)[0],
            n=n, hdr=h, raw=np.frombuffer(buf, np.uint8, n, i + HDR))
        i = buf.find(b"ITSQ", i + HDR + n)
