# UDOT MAP/SPaT samples

Public-domain data from the UDOT and Panasonic Connected Vehicle Data Ecosystem Program on
data.transportation.gov: MAP `aj9z-iw7k` and SPaT `iq8k-ytf6` (three intersections on State St,
Orem, UT; SPaT for Feb 2–8, 2025).

The app ships a converted 10-minute extract (`v2x-capture-android/app/src/main/assets/`).
To rebuild it:

```sh
curl -s -G "https://data.transportation.gov/resource/aj9z-iw7k.json" \
  --data-urlencode '$select=intersection_id,intersection_name,max_tmstp_utc,latitude,longitude,intersection_revision,lane_width,lane_set' \
  --data-urlencode '$limit=50' > map_3.json
for id in 6308 6311 6313; do
  curl -s -G "https://data.transportation.gov/resource/iq8k-ytf6.json" \
    --data-urlencode '$select=intersection_id,tmstp_utc,intersection_moy_utc,intersection_milliseconds,intersection_states' \
    --data-urlencode "\$where=intersection_id=$id AND tmstp_utc between '2025-02-04T22:00:00' and '2025-02-04T22:10:00'" \
    --data-urlencode '$order=tmstp_utc' --data-urlencode '$limit=20000' > spat_$id.json
done
python3 convert.py ../v2x-capture-android/app/src/main/assets
```
