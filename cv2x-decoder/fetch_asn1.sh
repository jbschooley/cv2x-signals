#!/bin/sh
# SPaT/MAP ASN.1 used by l2.py: ETSI TS 103 301 DSRC modules (ISO TS 19091, structurally the
# SAE J2735 SPAT/MapData) and ETSI-ITS-CDD, from forge.etsi.org under ETSI's BSD-3-Clause license.
set -e
cd "$(dirname "$0")" && mkdir -p asn1 && cd asn1
B=https://forge.etsi.org/rep/ITS/asn1/is_ts103301/-/raw/release2
for f in DSRC.asn DSRC-region.asn DSRC-addgrp-C.asn LICENSE; do curl -sf -o "$f" "$B/$f"; done
curl -sf -o ETSI-ITS-CDD.asn https://forge.etsi.org/rep/ITS/asn1/cdd_ts102894_2/-/raw/release2/ETSI-ITS-CDD.asn
echo "ASN.1 modules in $(pwd)"
