package dev.local.v2xcapture;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;

import java.util.List;
import org.junit.Test;

public class DriveLogicTest {
    private static final double M = 1 / 111320.0; // degrees latitude per metre
    private static final double LAT = 40.30, LON = -111.70;
    private static final double LON_M = M / Math.cos(Math.toRadians(LAT));

    /** Two northbound lanes 3.66 m apart (stop bar at LAT), straight and left. */
    private static List<DriveLogic.Lane> lanes() {
        DriveLogic.Lane straight = new DriveLogic.Lane(1, 10, 5, new double[][]{{LAT, LON}, {LAT - 100 * M, LON}});
        straight.movements.put('S', 4);
        straight.movements.put('R', 4);
        DriveLogic.Lane left = new DriveLogic.Lane(1, 11, 5,
                new double[][]{{LAT, LON - 3.66 * LON_M}, {LAT - 100 * M, LON - 3.66 * LON_M}});
        left.movements.put('L', 7);
        return List.of(straight, left);
    }

    @Test
    public void matchesApproachAheadAndAlwaysShowsAllApproachMovements() {
        // 50 m before the stop bar, in the straight lane, heading north, even with 1 m GPS accuracy:
        // all approach movements (L, S, R) should be shown instead of guessing a single lane.
        DriveLogic.Match m = DriveLogic.match(lanes(), LAT - 50 * M, LON, 0, 1.0, 3.66);
        assertNotNull(m);
        assertEquals(5, m.approach);
        assertEquals(50, m.toStopBarM, 0.5);
        assertNull(m.lane);
        assertEquals(Integer.valueOf(4), m.movements.get('S'));
        assertEquals(Integer.valueOf(4), m.movements.get('R'));
        assertEquals(Integer.valueOf(7), m.movements.get('L'));
    }

    @Test
    public void approachOnlyWhenGpsIsCoarse() {
        DriveLogic.Match m = DriveLogic.match(lanes(), LAT - 50 * M, LON, 0, 5.0, 3.66);
        assertNotNull(m);
        assertNull(m.lane);
        assertEquals(Integer.valueOf(4), m.movements.get('S')); // all movements of the approach
        assertEquals(Integer.valueOf(4), m.movements.get('R'));
        assertEquals(Integer.valueOf(7), m.movements.get('L'));
    }

    @Test
    public void lookaheadExtendsBeyondTheMappedLane() {
        DriveLogic.Match m = DriveLogic.match(lanes(), LAT - 250 * M, LON, 0, 1.0, 3.66);
        assertNotNull(m);
        assertEquals(250, m.toStopBarM, 1);
    }

    @Test
    public void gpsAFewMetresPastTheStopBarStillMatches() {
        // waiting at the line, GPS puts us 6 m into the intersection
        DriveLogic.Match m = DriveLogic.match(lanes(), LAT + 6 * M, LON, 0, 5.0, 3.66);
        assertNotNull(m);
        assertEquals(5, m.approach);
        assertEquals(0, m.toStopBarM, 0.01);
    }

    @Test
    public void ignoresWrongDirectionPastTheStopBarAndFarAway() {
        assertNull(DriveLogic.match(lanes(), LAT - 50 * M, LON, 180, 1.0, 3.66)); // driving away
        assertNull(DriveLogic.match(lanes(), LAT + 20 * M, LON, 0, 1.0, 3.66));   // already through
        assertNull(DriveLogic.match(lanes(), LAT - 50 * M, LON + 40 * LON_M, 0, 1.0, 3.66)); // another street
        assertNull(DriveLogic.match(lanes(), LAT - 400 * M, LON, 0, 1.0, 3.66)); // too far out
    }

    @Test
    public void describesCountdowns() {
        assertEquals("green, yellow in 13 s", DriveLogic.describe('G', 12.2, 12.2));
        assertEquals("yellow, red in 3 s", DriveLogic.describe('y', 2.5, -1));
        assertEquals("red, green in 13–26 s", DriveLogic.describe('R', 12.1, 25.5));
        assertEquals("no data", DriveLogic.describe('U', -1, -1));
        assertEquals("red, green in ?", DriveLogic.describe('R', -1, -1));
    }

    @Test
    public void phasesPutCurrentFirstAndRotateEndedPhaseToTheBottom() {
        // NB/SB straight green now; EB/WB left in 30 s; EB/WB straight in 31 s (same phase); NB left in 60 s
        List<DriveLogic.GroupNow> now = List.of(
                new DriveLogic.GroupNow(2, 'G', 20, 20), new DriveLogic.GroupNow(6, 'G', 20, 25),
                new DriveLogic.GroupNow(3, 'R', 30, 30), new DriveLogic.GroupNow(4, 'R', 31, 40),
                new DriveLogic.GroupNow(5, 'R', 60, 60), new DriveLogic.GroupNow(9, 'U', -1, -1));
        List<DriveLogic.Phase> p = DriveLogic.phases(now);
        assertEquals(4, p.size());
        assertEquals(true, p.get(0).current);
        assertEquals(2, p.get(0).groups.size());
        assertEquals(2, p.get(1).groups.size());   // 3 and 4 join (1 s apart)
        assertEquals(30, p.get(1).startS, 1e-9);
        assertEquals(5, p.get(2).groups.get(0).group);
        assertEquals(9, p.get(3).groups.get(0).group); // no data last

        // a moment later the straight phase has ended: 2 and 6 are red for a whole cycle
        List<DriveLogic.GroupNow> later = List.of(
                new DriveLogic.GroupNow(2, 'R', 150, 150), new DriveLogic.GroupNow(6, 'R', 150, 160),
                new DriveLogic.GroupNow(3, 'G', 15, 15), new DriveLogic.GroupNow(4, 'R', 1, 10),
                new DriveLogic.GroupNow(5, 'R', 40, 40));
        List<DriveLogic.Phase> q = DriveLogic.phases(later);
        assertEquals(3, q.get(0).groups.get(0).group);              // current on top
        assertEquals(2, q.get(q.size() - 1).groups.get(0).group);   // ended phase at the bottom
    }

    @Test
    public void predictsPositionBetweenFixesAndEasesRotationTheShortWay() {
        double[] p = DriveLogic.ahead(LAT, LON, 90, 15.6); // one second east at 35 mph
        double[] en = DriveLogic.enu(LAT, LON, p[0], p[1]);
        assertEquals(15.6, en[0], 0.01);
        assertEquals(0, en[1], 0.01);
        assertEquals(5, DriveLogic.ease(350, 20, 0.5), 1e-9);  // across north, not the long way
        assertEquals(340, DriveLogic.ease(20, 300, 0.5), 1e-9);
    }

    @Test
    public void followsACurvedApproachUsingTheSegmentAlongside() {
        // last 50 m run north to the stop bar; before that the road comes from the west (heading east)
        DriveLogic.Lane curved = new DriveLogic.Lane(2, 1, 1, new double[][]{
                {LAT, LON}, {LAT - 50 * M, LON}, {LAT - 60 * M, LON - 100 * LON_M}});
        curved.movements.put('S', 2);
        DriveLogic.Match m = DriveLogic.match(List.of(curved), LAT - 57 * M, LON - 70 * LON_M, 84, 4, 3.66);
        assertNotNull(m);   // heading east on the western leg: on the approach
        assertEquals(2, m.intersection);
        assertNull(DriveLogic.match(List.of(curved), LAT - 57 * M, LON - 70 * LON_M, 264, 4, 3.66)); // driving away
    }

    @Test
    public void prefersNearestIntersectionAlongCorridorEvenIfFartherLaneHasSmallerCrossTrack() {
        // Three lights in a line going north:
        //   ix 101 at +50 m (offset 1.2 m east of car)
        //   ix 102 at +220 m (offset 0.1 m east of car — smaller cross-track!)
        //   ix 103 at +460 m (beyond 300 m primary lookahead, inside 600 m corridor lookahead)
        DriveLogic.Lane near = new DriveLogic.Lane(101, 1, 1,
                new double[][]{{LAT + 50 * M, LON + 1.2 * LON_M}, {LAT - 50 * M, LON + 1.2 * LON_M}});
        near.movements.put('S', 2);
        DriveLogic.Lane mid = new DriveLogic.Lane(102, 1, 1,
                new double[][]{{LAT + 220 * M, LON + 0.1 * LON_M}, {LAT + 120 * M, LON + 0.1 * LON_M}});
        mid.movements.put('S', 4);
        DriveLogic.Lane far = new DriveLogic.Lane(103, 1, 1,
                new double[][]{{LAT + 460 * M, LON}, {LAT + 360 * M, LON}});
        far.movements.put('S', 6);
        List<DriveLogic.Lane> corridor = List.of(far, mid, near);

        DriveLogic.Match primary = DriveLogic.match(corridor, LAT, LON, 0, 2.0, 3.66);
        assertNotNull(primary);
        assertEquals(101, primary.intersection);
        assertEquals(50, primary.toStopBarM, 1.0);

        List<DriveLogic.Match> all = DriveLogic.matchAll(
                corridor, LAT, LON, 0, 2.0, 3.66, DriveLogic.NEXT_LOOKAHEAD_M);
        assertEquals(3, all.size());
        assertEquals(101, all.get(0).intersection);
        assertEquals(102, all.get(1).intersection);
        assertEquals(103, all.get(2).intersection);
    }

    @Test
    public void prefersOnRoadLightOverCloserOffCenterParallelStreet() {
        // Parallel frontage road 9 m east has a light 40 m ahead; our road has a light 120 m ahead (0.5 m offset)
        DriveLogic.Lane frontage = new DriveLogic.Lane(201, 1, 1,
                new double[][]{{LAT + 40 * M, LON + 9.0 * LON_M}, {LAT - 60 * M, LON + 9.0 * LON_M}});
        frontage.movements.put('S', 2);
        DriveLogic.Lane mainRoad = new DriveLogic.Lane(202, 1, 1,
                new double[][]{{LAT + 120 * M, LON + 0.5 * LON_M}, {LAT + 20 * M, LON + 0.5 * LON_M}});
        mainRoad.movements.put('S', 4);

        DriveLogic.Match m = DriveLogic.match(List.of(frontage, mainRoad), LAT, LON, 0, 1.5, 3.66);
        assertNotNull(m);
        assertEquals(202, m.intersection);
    }
}
