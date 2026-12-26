//! Deterministic palette frames. Clients supply their existing frame clock.
use std::time::{Duration, Instant, SystemTime};

use crate::RgbTheme;

/// Time to settle after the latest change.
pub const DURATION: Duration = Duration::from_millis(180);

/// Project one file's modification time onto the local monotonic clock once.
/// Late readers settle immediately. A missing or future stamp starts locally.
pub fn epoch(modified: Option<SystemTime>) -> Instant {
    let age = modified.and_then(|time| time.elapsed().ok()).unwrap_or_default().min(DURATION);
    let now = Instant::now();
    now.checked_sub(age).unwrap_or(now)
}
const SCALE: u32 = 1000;
const WHITE: Rgb = (255, 255, 255);
const BLACK: Rgb = (0, 0, 0);

/// WCAG 2.1 sRGB-to-linear luminance lookup table scaled by `1_000_000`.
const SRGB_LINEAR: [u32; 256] = [
    0, 304, 607, 911, 1214, 1518, 1821, 2125, 2428, 2732, 3035, 3347, 3677, 4025, 4391, 4777, 5182,
    5605, 6049, 6512, 6995, 7499, 8023, 8568, 9134, 9721, 10330, 10960, 11612, 12286, 12983, 13702,
    14444, 15209, 15996, 16807, 17642, 18500, 19382, 20289, 21219, 22174, 23153, 24158, 25187,
    26241, 27321, 28426, 29557, 30713, 31896, 33105, 34340, 35601, 36889, 38204, 39546, 40915,
    42311, 43735, 45186, 46665, 48172, 49707, 51269, 52861, 54480, 56128, 57805, 59511, 61246,
    63010, 64803, 66626, 68478, 70360, 72272, 74214, 76185, 78187, 80220, 82283, 84376, 86500,
    88656, 90842, 93059, 95307, 97587, 99899, 102_242, 104_616, 107_023, 109_462, 111_932, 114_435,
    116_971, 119_538, 122_139, 124_772, 127_438, 130_136, 132_868, 135_633, 138_432, 141_263,
    144_128, 147_027, 149_960, 152_926, 155_926, 158_961, 162_029, 165_132, 168_269, 171_441,
    174_647, 177_888, 181_164, 184_475, 187_821, 191_202, 194_618, 198_069, 201_556, 205_079,
    208_637, 212_231, 215_861, 219_526, 223_228, 226_966, 230_740, 234_551, 238_398, 242_281,
    246_201, 250_158, 254_152, 258_183, 262_251, 266_356, 270_498, 274_677, 278_894, 283_149,
    287_441, 291_771, 296_138, 300_544, 304_987, 309_469, 313_989, 318_547, 323_143, 327_778,
    332_452, 337_164, 341_914, 346_704, 351_533, 356_400, 361_307, 366_253, 371_238, 376_262,
    381_326, 386_429, 391_572, 396_755, 401_978, 407_240, 412_543, 417_885, 423_268, 428_690,
    434_154, 439_657, 445_201, 450_786, 456_411, 462_077, 467_784, 473_531, 479_320, 485_150,
    491_021, 496_933, 502_886, 508_881, 514_918, 520_996, 527_115, 533_276, 539_479, 545_724,
    552_011, 558_340, 564_712, 571_125, 577_580, 584_078, 590_619, 597_202, 603_827, 610_496,
    617_207, 623_960, 630_757, 637_597, 644_480, 651_406, 658_375, 665_387, 672_443, 679_542,
    686_685, 693_872, 701_102, 708_376, 715_694, 723_055, 730_461, 737_910, 745_404, 752_942,
    760_525, 768_151, 775_822, 783_538, 791_298, 799_103, 806_952, 814_847, 822_786, 830_770,
    838_799, 846_873, 854_993, 863_157, 871_367, 879_622, 887_923, 896_269, 904_661, 913_099,
    921_582, 930_111, 938_686, 947_307, 955_973, 964_686, 973_445, 982_251, 991_102, 1_000_000,
];

type Rgb = (u8, u8, u8);

fn relative_luminance((r, g, b): Rgb) -> u64 {
    let channel = |c: u8| u64::from(SRGB_LINEAR.get(usize::from(c)).copied().unwrap_or(0));
    (2126 * channel(r) + 7152 * channel(g) + 722 * channel(b)) / 10_000
}

/// WCAG 2.1 contrast ratio multiplied by 100 (for example, `450` is `4.50:1`).
fn contrast_x100(a: Rgb, b: Rgb) -> u64 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    ((hi + 50_000) * 100) / (lo + 50_000)
}

fn preserve_contrast(
    bg: Rgb,
    ink: Rgb,
    from_bg: Rgb,
    from_ink: Rgb,
    to_bg: Rgb,
    to_ink: Rgb,
    target: u64,
) -> Rgb {
    let floor = target.min(contrast_x100(from_bg, from_ink)).min(contrast_x100(to_bg, to_ink));
    if contrast_x100(bg, ink) >= floor {
        return ink;
    }
    let pole = if contrast_x100(bg, WHITE) >= contrast_x100(bg, BLACK) {
        WHITE
    } else {
        BLACK
    };
    if contrast_x100(bg, pole) <= floor {
        return pole;
    }
    let mut lo = 0;
    let mut hi = SCALE;
    while lo < hi {
        let mid = u32::midpoint(lo, hi);
        if contrast_x100(bg, mix(ink, pole, mid)) >= floor {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    mix(ink, pole, lo)
}

pub(super) fn mix(a: Rgb, b: Rgb, amount: u32) -> Rgb {
    let channel = |x: u8, y: u8| {
        let value = u32::from(x) * (SCALE - amount) + u32::from(y) * amount;
        u8::try_from((value + SCALE / 2) / SCALE).unwrap_or(y)
    };
    (channel(a.0, b.0), channel(a.1, b.1), channel(a.2, b.2))
}

/// One immutable, allocation-free transition. Retarget from the last displayed frame.
#[derive(Clone, Copy, Debug)]
pub struct Transition {
    from: RgbTheme,
    to: RgbTheme,
    start: Instant,
}

impl Transition {
    /// Begin a transition unless the palette is unchanged.
    pub fn new(from: RgbTheme, to: RgbTheme, start: Instant) -> Option<Self> {
        (from != to).then_some(Self { from, to, start })
    }

    /// Return the colors and whether the host needs another frame.
    pub fn frame(self, now: Instant) -> (RgbTheme, bool) {
        let elapsed = now.saturating_duration_since(self.start);
        if elapsed.is_zero() {
            return (self.from, true);
        }
        if elapsed >= DURATION {
            return (self.to, false);
        }
        let t = u32::try_from(elapsed.as_micros() * u128::from(SCALE) / DURATION.as_micros())
            .unwrap_or(SCALE);
        let eased = t * t * (3 * SCALE - 2 * t) / (SCALE * SCALE);
        let mut frame = self.from.blend(self.to, eased);
        // Keep foreground ink readable through polarity inversions. At a light/dark
        // crossover, two independently interpolated colors can converge on mid-gray.
        let bg = frame.bg;
        for (ink, from_ink, to_ink, floor) in [
            (&mut frame.text, self.from.text, self.to.text, 450),
            (&mut frame.subtle, self.from.subtle, self.to.subtle, 450),
            (&mut frame.muted, self.from.muted, self.to.muted, 300),
            (&mut frame.mark, self.from.mark, self.to.mark, 300),
            (&mut frame.title, self.from.title, self.to.title, 300),
            (&mut frame.third, self.from.third, self.to.third, 300),
            (&mut frame.changed, self.from.changed, self.to.changed, 300),
            (&mut frame.error, self.from.error, self.to.error, 300),
            (&mut frame.ok, self.from.ok, self.to.ok, 300),
            (&mut frame.warn, self.from.warn, self.to.warn, 300),
        ] {
            *ink = preserve_contrast(bg, *ink, self.from.bg, from_ink, self.to.bg, to_ink, floor);
        }
        (frame, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PRESETS, Theme};

    #[test]
    fn late_reader_skips_expired_frames() {
        let old = SystemTime::now() - Duration::from_secs(2);
        let start = epoch(Some(old));
        assert!(start.elapsed() >= DURATION);
        assert!(epoch(None) <= Instant::now());
    }

    #[test]
    fn every_pair_retargets_and_stops() {
        let start = Instant::now();
        for a in PRESETS {
            let from = Theme::shared(a.document).unwrap().1;
            let source = RgbTheme::from(&from);
            assert_eq!(Theme::from(source), from);
            assert!(Transition::new(source, source, start).is_none());
            for b in PRESETS.iter().filter(|p| p.id != a.id) {
                let target = RgbTheme::from(&Theme::shared(b.document).unwrap().1);
                let motion = Transition::new(source, target, start).unwrap();
                assert_eq!(motion.frame(start), (source, true));
                assert_eq!(motion.frame(start + DURATION), (target, false));
                let mid = motion.frame(start + DURATION / 2).0;
                let reverse = Transition::new(mid, source, start).unwrap();
                assert_eq!(reverse.frame(start).0, mid);
            }
        }
    }

    #[test]
    fn intermediate_frames_preserve_wcag_contrast_across_all_pairs() {
        let start = Instant::now();
        let presets: Vec<(&str, RgbTheme)> = PRESETS
            .iter()
            .map(|p| (p.id, RgbTheme::from(&Theme::shared(p.document).unwrap().1)))
            .collect();
        for (a_id, source) in &presets {
            for (b_id, target) in &presets {
                if a_id == b_id {
                    continue;
                }
                let motion = Transition::new(*source, *target, start).unwrap();
                for ms in (5..180).step_by(5) {
                    let (frame, more) = motion.frame(start + Duration::from_millis(ms));
                    assert!(more);
                    assert!(
                        contrast_x100(frame.bg, frame.text) >= 450,
                        "{a_id} -> {b_id} @ {ms}ms text contrast dropped"
                    );
                    assert!(
                        contrast_x100(frame.bg, frame.subtle) >= 450,
                        "{a_id} -> {b_id} @ {ms}ms subtle contrast dropped"
                    );
                    for (name, ink) in [
                        ("muted", frame.muted),
                        ("mark", frame.mark),
                        ("title", frame.title),
                        ("third", frame.third),
                        ("changed", frame.changed),
                        ("error", frame.error),
                        ("ok", frame.ok),
                        ("warn", frame.warn),
                    ] {
                        assert!(
                            contrast_x100(frame.bg, ink) >= 300,
                            "{a_id} -> {b_id} @ {ms}ms {name} contrast dropped"
                        );
                    }
                }
            }
        }
    }
}
