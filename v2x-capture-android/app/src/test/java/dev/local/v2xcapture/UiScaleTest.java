package dev.local.v2xcapture;

import static org.junit.Assert.assertEquals;

import org.junit.Test;

public class UiScaleTest {
    @Test
    public void clampsFactorsAndComposesPerElementScales() {
        UiScale s = new UiScale();
        assertEquals(1.0f, s.controlsScale(), 1e-5f);
        assertEquals(1.0f, s.bannerScale(), 1e-5f);
        assertEquals(1.0f, s.diagramScale(), 1e-5f);
        assertEquals(1.0f, s.phasesScale(), 1e-5f);

        s.setOverall(0.10f);
        assertEquals(UiScale.MIN_FACTOR, s.getOverall(), 1e-5f);
        s.setBanner(5.0f);
        assertEquals(UiScale.MAX_FACTOR, s.getBanner(), 1e-5f);
        assertEquals(1.0f, s.bannerScale(), 1e-5f); // 0.50 * 2.00

        s.setOverall(2.0f);
        s.setDiagram(2.0f);
        assertEquals(UiScale.MAX_EFFECTIVE, s.diagramScale(), 1e-5f); // capped at 3.00

        s.setOverall(Float.NaN);
        assertEquals(1.0f, s.getOverall(), 1e-5f);

        s.reset();
        assertEquals(1.0f, s.getOverall(), 1e-5f);
        assertEquals(1.0f, s.getBanner(), 1e-5f);
        assertEquals(1.0f, s.getDiagram(), 1e-5f);
    }

    @Test
    public void seekBarProgressRoundTripsAllSteps() {
        for (int p = 0; p <= UiScale.maxProgress(); p++) {
            float f = UiScale.factorFromProgress(p);
            assertEquals(p, UiScale.progressFromFactor(f));
        }
        assertEquals("50%", UiScale.pct(UiScale.factorFromProgress(0)));
        assertEquals("100%", UiScale.pct(1.0f));
        assertEquals("200%", UiScale.pct(UiScale.factorFromProgress(UiScale.maxProgress())));
    }

    @Test
    public void pixelConversionScalesIndependentlyOfSystemFontScale() {
        assertEquals(36.0f, UiScale.px(18.0f, 2.0f, 1.0f), 1e-5f);
        assertEquals(54.0f, UiScale.px(18.0f, 2.0f, 1.5f), 1e-5f);
        assertEquals(1, UiScale.ipx(0.1f, 1.0f, 0.5f)); // never rounds to 0 px
    }
}
