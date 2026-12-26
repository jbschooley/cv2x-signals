package dev.local.v2xcapture;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class ScreenmateHudThemeTest {
    @Test
    public void transparencyMapsToOpacityAndClamps() {
        ScreenmateHudTheme t = new ScreenmateHudTheme(true, 0.37773895f);
        assertTrue(t.dark);
        assertEquals(0.62226105f, t.opacity(), 1e-4f);
        assertEquals(159, t.alphaByte(1.0f));

        ScreenmateHudTheme maxT = new ScreenmateHudTheme(true, 0.99f);
        assertEquals(ScreenmateHudTheme.MAX_TRANSPARENCY, maxT.transparency, 1e-6f);
        assertEquals(0.20f, maxT.opacity(), 1e-5f);

        ScreenmateHudTheme neg = new ScreenmateHudTheme(false, -0.5f);
        assertFalse(neg.dark);
        assertEquals(0.0f, neg.transparency, 1e-6f);
        assertEquals(255, neg.alphaByte(1.0f));

        ScreenmateHudTheme nan = new ScreenmateHudTheme(true, Float.NaN);
        assertEquals(ScreenmateHudTheme.DEFAULT_TRANSPARENCY, nan.transparency, 1e-6f);
    }
}
