package dev.local.v2xcapture;

import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

/**
 * Replays SPaT rows (spat.csv from udot-samples/convert.py) and keeps the current state of every
 * signal group. Row: t_ms,intersection,now_tenths,"group:state:minEnd:maxEnd|..." where state is
 * one letter (R red, G/g green, Y/y yellow, F flashing red, f flashing yellow, D dark, U unknown).
 */
final class SpatReplay {
    static final class Group {
        char state = 'U';
        int minEnd = -1, maxEnd = -1; // J2735 TimeMark: tenths of a second within the hour, 36000 = unknown
        int nowTenths;                // the message's own time, same scale
        long rowTimeMs;               // when that message was sent
    }

    private final long[] times;
    private final int[] ids, nows;
    private final String[] groups;
    private int next = 0;
    /** intersection id -> signal group -> state */
    final Map<Integer, Map<Integer, Group>> state = new HashMap<>();

    SpatReplay(InputStream csv) throws IOException {
        List<String[]> rows = new ArrayList<>();
        try (BufferedReader r = new BufferedReader(new InputStreamReader(csv, StandardCharsets.UTF_8))) {
            r.readLine(); // header
            for (String line; (line = r.readLine()) != null; ) rows.add(line.split(",", 4));
        }
        times = new long[rows.size()];
        ids = new int[rows.size()];
        nows = new int[rows.size()];
        groups = new String[rows.size()];
        for (int i = 0; i < rows.size(); i++) {
            String[] c = rows.get(i);
            times[i] = Long.parseLong(c[0]);
            ids[i] = Integer.parseInt(c[1]);
            nows[i] = Integer.parseInt(c[2]);
            groups[i] = c.length > 3 ? c[3] : "";
        }
    }

    long startMs() { return times.length == 0 ? 0 : times[0]; }

    long endMs() { return times.length == 0 ? 0 : times[times.length - 1]; }

    /** Apply every message sent up to clockMs. Going backwards restarts from the beginning. */
    void advanceTo(long clockMs) {
        if (next > 0 && clockMs < times[next - 1]) { next = 0; state.clear(); }
        for (; next < times.length && times[next] <= clockMs; next++) apply(times[next], ids[next], nows[next], groups[next]);
    }

    /** Apply one SPaT message (same fields as a spat.csv row), e.g. one received live. */
    void apply(long timeMs, int intersection, int nowTenths, String groupList) {
        Map<Integer, Group> ix = state.computeIfAbsent(intersection, k -> new HashMap<>());
        for (String g : groupList.split("\\|")) {
            String[] p = g.split(":", -1);
            if (p.length < 4) continue;
            Group s = ix.computeIfAbsent(Integer.parseInt(p[0]), k -> new Group());
            s.state = p[1].isEmpty() ? 'U' : p[1].charAt(0);
            s.minEnd = p[2].isEmpty() ? -1 : Integer.parseInt(p[2]);
            s.maxEnd = p[3].isEmpty() ? -1 : Integer.parseInt(p[3]);
            s.nowTenths = nowTenths;
            s.rowTimeMs = timeMs;
        }
    }

    /** Seconds until this group's state ends (by minEndTime) at clockMs, or -1 if unknown. */
    static double secondsLeft(Group g, long clockMs) { return secondsUntil(g, g.minEnd, clockMs); }

    /** Same by maxEndTime: the latest the state can end (actuated signals). */
    static double secondsLeftMax(Group g, long clockMs) { return secondsUntil(g, g.maxEnd, clockMs); }

    private static double secondsUntil(Group g, int timeMark, long clockMs) {
        if (timeMark < 0 || timeMark >= 36000) return -1;
        double nowTenths = g.nowTenths + (clockMs - g.rowTimeMs) / 100.0;
        double left = (timeMark - nowTenths) % 36000;
        if (left < 0) left += 36000; // end time is in the next hour
        return left > 18000 ? 0 : left / 10.0; // more than 30 min "left" means it already passed
    }
}
