use serde::{Deserialize, Serialize};
use std::f64::consts::TAU;

pub const BANDS: usize = 16;
pub const LIMIT: i8 = 12;

// equalizer-nbands divides 20 Hz to 20 kHz into logarithmically spaced bands.
fn band_shape(index: usize) -> (f64, f64) {
    let ratio = 1000_f64.powf(1.0 / BANDS as f64);
    let low = 20.0 * ratio.powi(index as i32);
    let high = low * ratio;
    ((low + high) / 2.0, high - low)
}

pub fn frequency(index: usize) -> u16 {
    band_shape(index).0.round() as u16
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    #[default]
    Flat,
    BassBoost,
    Vocals,
    TrebleBoost,
    Rock,
    Acoustic,
    Electronic,
    Custom,
}

impl Preset {
    pub fn label(self) -> &'static str {
        match self {
            Self::Flat => "Flat",
            Self::BassBoost => "Bass boost",
            Self::Vocals => "Vocals",
            Self::TrebleBoost => "Treble boost",
            Self::Rock => "Rock",
            Self::Acoustic => "Acoustic",
            Self::Electronic => "Electronic",
            Self::Custom => "Custom",
        }
    }

    pub fn cycle(self, back: bool) -> Self {
        use Preset::*;
        let choices = [
            Flat,
            BassBoost,
            Vocals,
            TrebleBoost,
            Rock,
            Acoustic,
            Electronic,
            Custom,
        ];
        let index = choices.iter().position(|&p| p == self).unwrap();
        let step = if back { choices.len() - 1 } else { 1 };
        choices[(index + step) % choices.len()]
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct Equalizer {
    pub preset: Preset,
    custom: [i8; BANDS],
}

impl Equalizer {
    pub fn gains(self) -> [i8; BANDS] {
        match self.preset {
            Preset::Flat => [0; BANDS],
            Preset::BassBoost => [3, 4, 5, 4, 3, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            Preset::Vocals => [-3, -3, -2, -2, -1, -1, -1, 0, 1, 2, 3, 2, 1, 0, 0, 0],
            Preset::TrebleBoost => [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4, 4, 2],
            Preset::Rock => [2, 3, 4, 3, 1, 0, -1, -2, -1, 0, 1, 2, 3, 3, 2, 1],
            Preset::Acoustic => [0, 1, 2, 2, 1, 0, -1, -1, 0, 1, 2, 1, 1, 2, 2, 1],
            Preset::Electronic => [4, 5, 4, 3, 1, -1, -2, -1, 0, 1, 0, 1, 2, 3, 3, 2],
            Preset::Custom => self.custom,
        }
    }

    pub fn set(&mut self, band: usize, gain: i8) {
        let gain = gain.clamp(-LIMIT, LIMIT);
        let gains = self.gains();
        if gains[band] != gain {
            self.custom = gains;
            self.custom[band] = gain;
            self.preset = Preset::Custom;
        }
    }

    // Adjacent peaking filters overlap. Estimate the cascade's peak power on
    // a log sweep, then leave a little margin between the sampled frequencies.
    pub fn preamp(self) -> f64 {
        let gains = self.gains();
        if gains.iter().all(|&db| db <= 0) {
            return 1.0;
        }
        let mut peak = 1.0_f64;
        for rate in [44_100.0, 48_000.0] {
            let filters = std::array::from_fn::<_, BANDS, _>(|i| {
                let (center, width) = band_shape(i);
                let gain = 10_f64.powf(f64::from(gains[i]) / 20.0);
                let alpha = (TAU * width / (2.0 * rate)).tan();
                ((TAU * center / rate).cos(), alpha, gain)
            });
            for step in 0..=256 {
                let hz = 20.0 * 1000_f64.powf(f64::from(step) / 256.0);
                let (sin, cos) = (TAU * hz / rate).sin_cos();
                let mut power = 1.0;
                for &(center_cos, alpha, gain) in &filters {
                    let offset = (cos - center_cos).powi(2);
                    let width = (sin * alpha).powi(2);
                    power *= (offset + width * gain) / (offset + width / gain);
                }
                peak = peak.max(power);
            }
        }
        0.98 / peak.sqrt()
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.custom
                .iter()
                .all(|gain| (-LIMIT..=LIMIT).contains(gain)),
            "Equalizer gains must be between -{LIMIT} and +{LIMIT} dB"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equalizer_leaves_cuts_alone_and_reserves_headroom_for_overlapping_boosts() {
        let mut eq = Equalizer::default();
        assert_eq!(eq.preamp(), 1.0);
        eq.set(2, -6);
        assert_eq!(eq.preamp(), 1.0);
        eq.set(2, 6);
        assert!((0.48..=0.51).contains(&eq.preamp()));
        eq.set(1, 6);
        eq.set(3, 6);
        assert!(eq.preamp() < 0.4);
        for i in 0..16 {
            eq.set(i, 12);
        }
        assert!((0.08..0.10).contains(&eq.preamp()));
    }
}
